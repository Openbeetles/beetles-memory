use bm_adapter::{AdapterCommand, AdapterOperation, AdapterResponse, AdapterSdkReport};
use bm_entry::{
    EntryAuthConfig, EntryIdempotencyConfig, EntryIdentity, EntryRuntime, EntryRuntimeConfig,
    EntryRuntimeFactory, EntryRuntimeManager, EntryRuntimeScope, EntryScope, EntryTransportConfig,
    EntryTransportContext, MemoryLearningServiceStatusRequest,
};
use bm_sdk::{
    LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryCapabilityPolicy,
    MemoryEvidenceAuthority, MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryRecallRequest,
    MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy, MemoryWriteCandidate,
    MemoryWriteRequest, StoreBackendConfig,
};

mod support;

fn service_report(runtime: &EntryRuntime) -> bm_entry::MemoryLearningServiceReport {
    let authority = runtime
        .learning_service_status_authority()
        .expect("service status authority");
    runtime
        .memory_learning_service_report(MemoryLearningServiceStatusRequest { authority })
        .expect("service status")
}

fn config() -> EntryRuntimeConfig {
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    let profile = support::host_production_profile();
    EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "agent-main".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "local".to_string(),
            chat_id: "chat-1".to_string(),
        },
        store: StoreBackendConfig::in_memory(profile)
            .expect("store config")
            .with_fsync(false),
        transports: EntryTransportConfig::all_disabled().with_cli(true),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 32 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    }
}

fn context(operation: AdapterOperation, idempotency_key: &str) -> EntryTransportContext {
    EntryTransportContext::new(
        "req-1",
        bm_adapter::TransportKind::Cli,
        bm_adapter::TransportMode::InProcess,
        operation,
        "source-1",
        "local_cli",
        idempotency_key,
        "audit-1",
        support::trusted_local_auth("operator"),
    )
}

fn write_command(name: &str, chat_id: &str, marker: &str) -> AdapterCommand {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Project,
        topic: "entry-runtime".to_string(),
    };
    AdapterCommand::Write(MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: name.to_string(),
            authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
            target: target.clone(),
            long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::Text {
                topic: "entry-runtime".to_string(),
                body: format!(
                    "Entry runtime factory shares one MemoryStoreHandle across scoped runtimes. Marker: {marker}."
                ),
                keywords: vec![
                    "entry".to_string(),
                    "runtime".to_string(),
                    "factory".to_string(),
                ],
            },
            evidence_refs: vec![format!("{chat_id}:entry-runtime-factory-contract")],
            canonical_entities: Vec::new(),
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::RuntimeGate,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "entry runtime shared-store fixture".to_string(),
            }),
            governed_evidence_refs: Vec::new(),
        }],
    })
}

#[test]
fn persistent_store_config_rejects_relative_path_before_runtime_open() {
    let profile = config().store.profile();
    let error = StoreBackendConfig::sqlite("target/bm-memory.sqlite3", profile)
        .expect_err("relative sqlite store path must fail during config construction");
    assert!(error.to_string().contains("absolute"), "{error}");
}

#[test]
fn entry_runtime_exposes_store_open_repair_report() {
    let database = std::env::temp_dir().join(format!(
        "beetle-memory-entry-open-report-{}-{}.sqlite3",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let mut config = config();
    config.store = StoreBackendConfig::sqlite(&database, config.store.profile())
        .expect("SQLite store config")
        .with_fsync(false);
    let runtime = EntryRuntime::open(config).expect("entry runtime");
    let report = runtime.store_open_report();
    assert_eq!(report.backend, "sqlite");
    assert!(report.repair.checked);
    assert!(!report.repair.repaired);
    assert!(report.repair.findings.is_empty(), "{report:?}");
    drop(runtime);
    std::fs::remove_file(database).unwrap();
}

#[test]
fn entry_runtime_dispatches_adapter_command_through_sdk_runtime() {
    let runtime = EntryRuntime::open(config()).expect("entry runtime");
    let response = runtime
        .handle(
            context(AdapterOperation::Recall, "idem-recall-1"),
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "release".to_string(),
                limit: 2,
                tool_registry_refs: Vec::new(),
            }),
        )
        .expect("entry handle");

    match response.adapter {
        AdapterResponse::Accepted {
            request_id,
            audit_id,
            report: AdapterSdkReport::Recall(report),
            ..
        } => {
            assert_eq!(request_id, "req-1");
            assert_eq!(audit_id, "audit-1");
            assert_eq!(report.query, "release");
            assert_eq!(response.status.as_str(), "accepted");
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn stopping_learning_preserves_entry_write_and_recall() {
    let runtime = EntryRuntime::open(config()).expect("entry runtime");
    runtime
        .shutdown_memory_learning_service(
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        )
        .expect("stop learning service");

    let written = runtime
        .handle(
            context(AdapterOperation::Write, "write-after-learning-stop"),
            write_command("stopped_learning", "chat-1", "STOPPED_LEARNING"),
        )
        .expect("committed write must return its response");
    assert!(matches!(
        written.adapter,
        AdapterResponse::Accepted { report: AdapterSdkReport::Write(report), .. }
            if report.changed == 1
    ));

    let recalled = runtime
        .handle(
            context(AdapterOperation::Recall, "recall-after-learning-stop"),
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "entry runtime".to_string(),
                limit: 4,
                tool_registry_refs: Vec::new(),
            }),
        )
        .expect("recall must return its response");
    assert!(matches!(
        recalled.adapter,
        AdapterResponse::Accepted { report: AdapterSdkReport::Recall(report), .. }
            if report.delivery_report.selected_candidate_ids.len() == 1
    ));
}

#[test]
fn entry_runtime_response_preserves_the_dispatch_budget_lease() {
    let runtime = EntryRuntime::open(config()).expect("entry runtime");
    let lease = runtime.acquire_budget_lease().expect("budget lease");
    let expected = lease.report().clone();
    let response = runtime
        .handle_with_budget_lease(
            context(AdapterOperation::Recall, "idem-recall-budget-lease"),
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "release".to_string(),
                limit: 2,
                tool_registry_refs: Vec::new(),
            }),
            &lease,
        )
        .expect("leased entry handle");

    assert_eq!(response.budget_report.report_id, expected.report_id);
    assert_eq!(
        response.budget_report.adapter_budget,
        expected.adapter_budget
    );
}

#[test]
fn entry_runtime_factory_builds_scoped_runtimes_on_shared_store() {
    let config = config();
    let factory = EntryRuntimeFactory::open(config.base_config()).expect("factory");
    let runtime_a = factory
        .runtime_for_scope(EntryRuntimeScope {
            identity: config.identity.clone(),
            scope: EntryScope {
                conversation_id: None,
                channel: "local".to_string(),
                chat_id: "chat-a".to_string(),
            },
        })
        .expect("runtime a");
    let runtime_b = factory
        .runtime_for_scope(EntryRuntimeScope {
            identity: config.identity.clone(),
            scope: EntryScope {
                conversation_id: None,
                channel: "local".to_string(),
                chat_id: "chat-b".to_string(),
            },
        })
        .expect("runtime b");

    assert_eq!(runtime_a.runtime().scope().chat_id, "chat-a");
    assert_eq!(runtime_b.runtime().scope().chat_id, "chat-b");
    assert_ne!(
        runtime_a.runtime().scope().chat_id,
        runtime_b.runtime().scope().chat_id
    );
    assert_eq!(
        runtime_a.runtime().memory_space_id(),
        runtime_b.runtime().memory_space_id()
    );
    assert_eq!(
        runtime_a.runtime().subject_id(),
        runtime_b.runtime().subject_id()
    );
    assert_eq!(service_report(&runtime_a).attachment_count, 2);
    assert_eq!(service_report(&runtime_b).attachment_count, 2);

    let write = runtime_a
        .handle(
            context(AdapterOperation::Write, "idem-factory-write"),
            write_command("factory_shared_store", "chat-a", "FACTORY_SHARED_STORE"),
        )
        .expect("write through runtime a");
    match write.adapter {
        AdapterResponse::Accepted {
            report: AdapterSdkReport::Write(report),
            ..
        } => {
            assert!(report.accepted);
            assert_eq!(
                report.changed, 1,
                "shared-store seed must be a material write: {report:?}"
            );
        }
        other => panic!("unexpected write: {other:?}"),
    }

    let recall = runtime_b
        .handle(
            context(AdapterOperation::Recall, "idem-factory-recall"),
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "entry runtime".to_string(),
                limit: 4,
                tool_registry_refs: Vec::new(),
            }),
        )
        .expect("recall through runtime b");

    match recall.adapter {
        AdapterResponse::Accepted {
            report: AdapterSdkReport::Recall(report),
            ..
        } => {
            assert!(report.procedural_delivery_reports.is_empty());
            assert_eq!(report.delivery_report.selected_candidate_ids.len(), 1);
            assert_eq!(report.delivery_report.rendered_capsules.len(), 1);
            assert_eq!(
                report
                    .delivery_report
                    .rendered_capsules
                    .iter()
                    .filter(|capsule| capsule.content.contains("FACTORY_SHARED_STORE"))
                    .count(),
                1
            );
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn learning_admission_preserves_new_and_existing_foreground_scopes() {
    let config = config();
    let manager = EntryRuntimeManager::open(config.base_config()).unwrap();
    let open = |channel: &str, chat: &str| {
        let mut scope = config.runtime_scope();
        scope.scope.channel = channel.to_string();
        scope.scope.chat_id = chat.to_string();
        manager.runtime_for_scope(scope).unwrap()
    };
    let write = |runtime: &EntryRuntime, marker: &str| {
        let response = runtime
            .handle(
                context(AdapterOperation::Write, marker),
                write_command(marker, &runtime.runtime().scope().chat_id, marker),
            )
            .unwrap();
        assert!(matches!(response.adapter, AdapterResponse::Accepted {
            report: AdapterSdkReport::Write(report), ..
        } if report.changed == 1));
    };
    let limit = bm_entry::MemoryLearningWorkerLimits::default().max_attachments;
    let active: Vec<_> = (0..limit)
        .map(|i| open("local", &format!("chat-{i}")))
        .collect();
    assert_eq!(service_report(&active[0]).attachment_count, limit);
    let overflow = open("local", "overflow");
    assert_eq!(
        overflow.memory_learning_unavailable_at_open(),
        Some(bm_entry::MemoryLearningUnavailable::AtCapacity)
    );
    assert_eq!(service_report(&overflow).attachment_count, limit);
    write(&overflow, "capacity_write");
    write(&active[0], "existing_write");
    active[0]
        .shutdown_memory_learning_service(
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        )
        .unwrap();
    for (channel, chat) in [("local", "new_chat"), ("another", "new_channel")] {
        let new_runtime = open(channel, chat);
        assert_eq!(
            new_runtime.memory_learning_unavailable_at_open(),
            Some(bm_entry::MemoryLearningUnavailable::Stopped)
        );
        assert_eq!(service_report(&new_runtime).state, "stopped");
        write(&new_runtime, chat);
    }
    write(&active[0], "stopped_write");
}

#[test]
fn learning_capacity_retries_after_eviction_and_concurrent_cache_hits() {
    use std::sync::{Arc, Barrier};
    let config = config();
    let limit = bm_entry::MemoryLearningWorkerLimits::default().max_attachments;
    let manager = EntryRuntimeManager::from_factory(
        EntryRuntimeFactory::open(config.base_config()).unwrap(),
        Some(limit),
    )
    .unwrap();
    let open = |chat: &str| {
        let mut scope = config.runtime_scope();
        scope.scope.chat_id = chat.into();
        manager.runtime_for_scope(scope).unwrap()
    };
    let report = |runtime: &EntryRuntime| {
        let authority = runtime
            .runtime()
            .learning_attachment_status_authority()
            .unwrap();
        runtime.memory_learning_attachment_report(bm_entry::MemoryLearningAttachmentStatusRequest {
            authority,
        })
    };
    // Smaller profiles keep enough evicted runtimes live to fill the same service.
    let mut held: Vec<_> = (0..limit - manager.max_runtimes())
        .map(|i| open(&format!("held-{i}")))
        .collect();
    for i in 0..manager.max_runtimes() {
        drop(open(&format!("cached-{i}")));
    }
    let immediate = open("immediate");
    assert_eq!(
        immediate.memory_learning_unavailable_at_open(),
        Some(bm_entry::MemoryLearningUnavailable::AtCapacity)
    );
    report(&immediate).expect("attachment recovered during eviction");
    assert_eq!(service_report(&immediate).attachment_count, limit);
    held.push(immediate);
    for i in 1..manager.max_runtimes() {
        held.push(open(&format!("active-{i}")));
    }
    let delayed = open("delayed");
    assert_eq!(
        delayed.memory_learning_unavailable_at_open(),
        Some(bm_entry::MemoryLearningUnavailable::AtCapacity)
    );
    assert!(report(&delayed).is_err());
    let write = |runtime: &EntryRuntime| {
        runtime
            .handle(
                context(AdapterOperation::Write, "deferred-idem"),
                write_command("deferred", "delayed", "DEFERRED"),
            )
            .unwrap()
            .adapter
    };
    assert!(matches!(write(&delayed), AdapterResponse::Accepted { .. }));
    drop(held.remove(limit - manager.max_runtimes()));
    assert_eq!(service_report(&delayed).attachment_count, limit - 1);
    let barrier = Barrier::new(6);
    std::thread::scope(|threads| {
        for _ in 0..6 {
            threads.spawn(|| {
                barrier.wait();
                let same = open("delayed");
                assert!(Arc::ptr_eq(&same, &delayed));
                report(&same).expect("recovered in place");
            });
        }
    });
    assert_eq!(service_report(&delayed).attachment_count, limit);
    assert_eq!(
        delayed.memory_learning_unavailable_at_open(),
        Some(bm_entry::MemoryLearningUnavailable::AtCapacity)
    );
    assert!(matches!(write(&delayed), AdapterResponse::Replayed { .. }));
    let recalled = delayed
        .handle(
            context(AdapterOperation::Recall, "recovered-recall"),
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "entry runtime".into(),
                limit: 4,
                tool_registry_refs: vec![],
            }),
        )
        .unwrap();
    assert!(matches!(recalled.adapter, AdapterResponse::Accepted {
        report: AdapterSdkReport::Recall(report), ..
    } if !report.delivery_report.selected_candidate_ids.is_empty()));
}

#[test]
fn learning_group_reopens_after_its_last_attachment_is_released() {
    let config = config();
    let factory = EntryRuntimeFactory::open(config.base_config()).unwrap();
    let first = factory.runtime_for_scope(config.runtime_scope()).unwrap();
    drop(first);
    let next = factory.runtime_for_scope(config.runtime_scope()).unwrap();
    assert_eq!(service_report(&next).attachment_count, 1);
    assert_eq!(next.memory_learning_unavailable_at_open(), None);
}

#[test]
fn entry_runtime_manager_reuses_scoped_runtime_idempotency_cache() {
    let config = config();
    let manager = EntryRuntimeManager::open(config.base_config()).expect("manager");
    let scope = config.runtime_scope();
    let runtime_a = manager
        .runtime_for_scope(scope.clone())
        .expect("runtime first lookup");
    let runtime_b = manager
        .runtime_for_scope(scope)
        .expect("runtime second lookup");

    assert!(std::sync::Arc::ptr_eq(&runtime_a, &runtime_b));

    let first = runtime_a
        .handle(
            context(AdapterOperation::Write, "idem-manager-write"),
            write_command("manager_idempotency", "chat-1", "MANAGER_IDEMPOTENCY"),
        )
        .expect("first write");
    let second = runtime_b
        .handle(
            context(AdapterOperation::Write, "idem-manager-write"),
            write_command("manager_idempotency", "chat-1", "MANAGER_IDEMPOTENCY"),
        )
        .expect("second write");

    assert!(matches!(first.adapter, AdapterResponse::Accepted { .. }));
    match second.adapter {
        AdapterResponse::Replayed {
            mutation_operation_id,
            ..
        } => assert_eq!(mutation_operation_id, "idem-manager-write"),
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn entry_runtime_manager_bounds_cache_without_splitting_active_scope() {
    let config = config();
    let manager = EntryRuntimeManager::from_factory(
        bm_entry::EntryRuntimeFactory::open(config.base_config()).expect("factory"),
        Some(1),
    )
    .expect("manager");
    assert_eq!(manager.max_runtimes(), 1);
    let scope_a = config.runtime_scope();
    let scope_b = EntryRuntimeScope {
        identity: config.identity.clone(),
        scope: EntryScope {
            conversation_id: None,
            channel: "local".to_string(),
            chat_id: "chat-b".to_string(),
        },
    };

    let runtime_a_first = manager
        .runtime_for_scope(scope_a.clone())
        .expect("runtime a first");
    let first_write = runtime_a_first
        .handle(
            context(AdapterOperation::Write, "idem-manager-active-evicted"),
            write_command("manager_active_evicted", "chat-1", "MANAGER_ACTIVE_EVICTED"),
        )
        .expect("first write");
    let _runtime_b = manager.runtime_for_scope(scope_b).expect("runtime b");
    let runtime_a_second = manager
        .runtime_for_scope(scope_a)
        .expect("runtime a second");

    assert!(std::sync::Arc::ptr_eq(&runtime_a_first, &runtime_a_second));
    assert!(matches!(
        first_write.adapter,
        AdapterResponse::Accepted { .. }
    ));

    let second_write = runtime_a_second
        .handle(
            context(AdapterOperation::Write, "idem-manager-active-evicted"),
            write_command("manager_active_evicted", "chat-1", "MANAGER_ACTIVE_EVICTED"),
        )
        .expect("second write");
    match second_write.adapter {
        AdapterResponse::Replayed {
            mutation_operation_id,
            ..
        } => assert_eq!(mutation_operation_id, "idem-manager-active-evicted"),
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn entry_runtime_manager_rejects_zero_cache_limit() {
    let config = config();
    let factory = bm_entry::EntryRuntimeFactory::open(config.base_config()).expect("factory");
    let error = match EntryRuntimeManager::from_factory(factory, Some(0)) {
        Ok(_) => panic!("zero cache limit should fail"),
        Err(error) => error,
    };

    assert_eq!(error.stage(), "entry_runtime_manager");
}

#[test]
fn entry_runtime_manager_uses_the_store_authority_report_and_clamps_requests() {
    let config = config();
    let manager = EntryRuntimeManager::from_factory(
        bm_entry::EntryRuntimeFactory::open(config.base_config()).expect("factory"),
        Some(usize::MAX),
    )
    .expect("manager");
    let budget = manager.runtime_budget();

    assert_eq!(
        manager.max_runtimes(),
        budget.llm_gateway_budget.runtime_cache_max_runtimes
    );
    assert_eq!(budget.report_id, manager.runtime_budget().report_id);
}

#[test]
fn entry_runtime_rejects_operation_mismatch_before_sdk_runtime_call() {
    let runtime = EntryRuntime::open(config()).expect("entry runtime");
    let response = runtime
        .handle(
            context(AdapterOperation::Write, "idem-mismatch-1"),
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "release".to_string(),
                limit: 2,
                tool_registry_refs: Vec::new(),
            }),
        )
        .expect("entry handle");

    match response.adapter {
        AdapterResponse::Rejected { error_key, .. } => {
            assert_eq!(error_key, bm_adapter::AdapterErrorKey::OperationMismatch);
            assert_eq!(response.status.as_str(), "rejected");
        }
        other => panic!("unexpected response: {other:?}"),
    }
}
