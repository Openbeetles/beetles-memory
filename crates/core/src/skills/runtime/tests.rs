use super::*;
use crate::error::{Error, Result};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
struct StubSkillStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl SkillStorage for StubSkillStorage {
    fn list_names(&self) -> Result<Vec<String>> {
        Ok(self
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .ok_or_else(|| Error::config("skill", "missing"))
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), content.to_vec());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        Ok(())
    }
}

fn runtime_skill_record(
    name: &str,
    topic: &str,
    title: &str,
    summary: &str,
    procedure: &str,
    observed_at: u64,
) -> RuntimeSkillRecord {
    RuntimeSkillRecord {
        name: name.to_string(),
        origin: RuntimeSkillOrigin::RuntimeLearned,
        title: title.to_string(),
        topic: topic.to_string(),
        summary: summary.to_string(),
        procedure: procedure.to_string(),
        citations: Vec::new(),
        source_chat_id: Some("chat-1".to_string()),
        observed_at,
        updated_at: observed_at,
        last_used_at: None,
        use_count: 0,
        quality_score: 0,
        status: RuntimeSkillStatus::Active,
        validated_success_count: 0,
        mismatch_count: 0,
        revision_count: 0,
        revision_pending: false,
        last_outcome_at: None,
        last_outcome_note: String::new(),
        supersedes: Vec::new(),
        component_topics: vec![topic.to_string()],
        genome_lineage: Vec::new(),
        strategy_diffs: Vec::new(),
        retired_at: None,
        retirement_reason: String::new(),
    }
}

#[test]
fn runtime_skill_recall_is_read_only_with_nonempty_positive_control() {
    let storage = StubSkillStorage::default();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Apply the release patch safely.".to_string(),
            content: "1. inspect diff\n2. patch\n3. verify".to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();
    let before = storage.files.lock().unwrap().clone();
    assert!(!before.is_empty());
    let block =
        build_runtime_skill_recall_block(&storage, "release patch flow", Some("chat-1"), 200, 4096)
            .expect("a real stored procedure must be delivered");
    assert!(block.contains("Release patch flow"));
    assert!(
        *storage.files.lock().unwrap() == before,
        "recall must not mutate usage counters, lifecycle, or procedural material"
    );
}

#[test]
fn record_runtime_skill_outcome_marks_validated_and_revision_pending_states() {
    let storage = StubSkillStorage::default();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Apply the release patch safely.".to_string(),
            content: "1. inspect diff\n2. patch\n3. verify".to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();

    record_runtime_skill_outcomes(
        &storage,
        &[String::from("runtime_skill__release_patch_flow")],
        RuntimeSkillReuseOutcome::Succeeded,
        200,
        "final_answer",
    )
    .unwrap();
    record_runtime_skill_outcomes(
        &storage,
        &[String::from("runtime_skill__release_patch_flow")],
        RuntimeSkillReuseOutcome::Mismatch,
        260,
        "surface_finalization",
    )
    .unwrap();

    let record = parse_runtime_skill_record(
        "runtime_skill__release_patch_flow",
        &get_skill_content(&storage, "runtime_skill__release_patch_flow").unwrap(),
    )
    .unwrap();
    assert_eq!(record.validated_success_count, 1);
    assert_eq!(record.mismatch_count, 1);
    assert_eq!(record.revision_count, 1);
    assert!(record.revision_pending);
    assert_eq!(record.last_outcome_at, Some(260));
    assert_eq!(record.last_outcome_note, "surface_finalization");
}

#[test]
fn runtime_skill_recall_prefers_exact_topic_and_provenance() {
    let storage = StubSkillStorage::default();
    let changed = upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "network_setup".to_string(),
            title: "Network setup".to_string(),
            summary: "Bring up Wi-Fi and verify logs".to_string(),
            content: "- connect wifi\n- check /tmp/log".to_string(),
            citations: vec!["transcript:chat-1#message=2".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();
    assert!(changed);

    let hits = retrieve_runtime_skill_hits(&storage, "继续 network setup", Some("chat-1"), 200, 3);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.topic, "network_setup");
    assert!(hits[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("exact topic")));
}

#[test]
fn runtime_skill_recall_prefers_validated_skill_and_surfaces_learning_reason() {
    let storage = StubSkillStorage::default();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Validated release patch procedure.".to_string(),
            content: "1. inspect diff\n2. patch\n3. verify".to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: "runtime_skill__release_patch_fallback".to_string(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch fallback".to_string(),
            summary: "Fresh promoted procedure.".to_string(),
            content: "1. inspect diff\n2. patch\n3. verify".to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 120,
        },
    )
    .unwrap();
    record_runtime_skill_outcomes(
        &storage,
        &[String::from("runtime_skill__release_patch_flow")],
        RuntimeSkillReuseOutcome::Succeeded,
        200,
        "final_answer",
    )
    .unwrap();

    let hits = retrieve_runtime_skill_hits(
        &storage,
        "继续按 release patch flow 做",
        Some("chat-1"),
        300,
        3,
    );

    assert_eq!(hits[0].record.name, "runtime_skill__release_patch_flow");
    assert!(hits[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("validated reuse")));
}

#[test]
fn governed_runtime_skill_write_rejects_weak_procedure() {
    let storage = StubSkillStorage::default();
    let outcome = write_governed_runtime_skills(
        &storage,
        &[RuntimeSkillWrite {
            name: String::new(),
            topic: "owner_timezone".to_string(),
            title: "Owner timezone".to_string(),
            summary: "Timezone note".to_string(),
            content: "Owner timezone is Asia/Shanghai.".to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        }],
        RuntimeSkillWriteSource::Extraction,
    )
    .unwrap();
    assert_eq!(outcome.accepted, 0);
    assert_eq!(outcome.rejected, 1);
    assert_eq!(
        outcome.reports[0].reason,
        RuntimeSkillWriteReason::WeakProcedure
    );
    assert!(storage.list_names().unwrap().is_empty());
}

#[test]
fn governed_runtime_skill_write_accepts_structured_procedure() {
    let storage = StubSkillStorage::default();
    let outcome = write_governed_runtime_skills(
        &storage,
        &[RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Patch the release and verify the result".to_string(),
            content: "1. inspect release diff\n2. patch rollback guards\n3. verify logs"
                .to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        }],
        RuntimeSkillWriteSource::TaskLearning,
    )
    .unwrap();
    assert_eq!(outcome.accepted, 1);
    assert_eq!(outcome.changed, 1);
    assert!(storage
        .list_names()
        .unwrap()
        .iter()
        .any(|name| name == "runtime_skill__release_patch_flow"));
}

#[test]
fn governed_runtime_skill_write_shapes_classify_mixed_input_without_changes() {
    let outcome = govern_runtime_skill_write_shapes(
        &[
            RuntimeSkillWrite {
                name: "caller_supplied_name".to_string(),
                topic: "  release_patch_flow  ".to_string(),
                title: "Release patch flow".to_string(),
                summary: "Patch the release and verify the result".to_string(),
                content: "1. inspect release diff\n2. patch rollback guards\n3. verify logs"
                    .to_string(),
                citations: Vec::new(),
                source_chat_id: Some("chat-1".to_string()),
                observed_at: 100,
            },
            RuntimeSkillWrite {
                name: "another_caller_name".to_string(),
                topic: "owner_timezone".to_string(),
                title: "Owner timezone".to_string(),
                summary: "Timezone note".to_string(),
                content: "Owner timezone is Asia/Shanghai.".to_string(),
                citations: Vec::new(),
                source_chat_id: Some("chat-1".to_string()),
                observed_at: 100,
            },
        ],
        RuntimeSkillWriteSource::Extraction,
    );

    assert_eq!(outcome.source, RuntimeSkillWriteSource::Extraction);
    assert_eq!(outcome.submitted, 2);
    assert_eq!(outcome.accepted, 1);
    assert_eq!(outcome.rejected, 1);
    assert_eq!(outcome.changed, 0);
    assert_eq!(outcome.reports.len(), 2);
    assert_eq!(
        outcome.reports[0].source,
        RuntimeSkillWriteSource::Extraction
    );
    assert_eq!(outcome.reports[0].action, RuntimeSkillWriteAction::Accepted);
    assert_eq!(
        outcome.reports[0].reason,
        RuntimeSkillWriteReason::ProceduralMemory
    );
    assert_eq!(outcome.reports[0].topic, "release_patch_flow");
    assert_eq!(
        outcome.reports[1].source,
        RuntimeSkillWriteSource::Extraction
    );
    assert_eq!(outcome.reports[1].action, RuntimeSkillWriteAction::Rejected);
    assert_eq!(
        outcome.reports[1].reason,
        RuntimeSkillWriteReason::WeakProcedure
    );
    assert_eq!(outcome.reports[1].topic, "owner_timezone");
}

#[test]
fn runtime_skill_record_persists_runtime_learned_origin_for_task_learning() {
    let storage = StubSkillStorage::default();
    let outcome = write_governed_runtime_skills(
        &storage,
        &[RuntimeSkillWrite {
            name: "runtime_skill__release_guard".to_string(),
            topic: "release".to_string(),
            title: "Release guard".to_string(),
            summary: "Check release artifacts before publishing.".to_string(),
            content: "1. run gates\n2. inspect artifacts\n3. dry run publish".to_string(),
            citations: vec!["test".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 1_800_000_000,
        }],
        RuntimeSkillWriteSource::TaskLearning,
    )
    .expect("write");

    assert_eq!(outcome.accepted, 1);
    let records = list_runtime_skill_records(&storage);
    assert_eq!(records[0].origin, RuntimeSkillOrigin::RuntimeLearned);
}

#[test]
fn governed_runtime_skill_write_regression_suite_covers_reason_matrix() {
    let weak_storage = StubSkillStorage::default();
    let weak = write_governed_runtime_skills(
        &weak_storage,
        &[RuntimeSkillWrite {
            name: String::new(),
            topic: "owner_timezone".to_string(),
            title: "Owner timezone".to_string(),
            summary: "Timezone note".to_string(),
            content: "Owner timezone is Asia/Shanghai.".to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        }],
        RuntimeSkillWriteSource::Extraction,
    )
    .unwrap();
    assert_eq!(weak.accepted, 0);
    assert_eq!(
        weak.reports[0].reason,
        RuntimeSkillWriteReason::WeakProcedure
    );

    let raw_storage = StubSkillStorage::default();
    let raw = write_governed_runtime_skills(
        &raw_storage,
        &[RuntimeSkillWrite {
            name: String::new(),
            topic: "panic_log".to_string(),
            title: "panic log".to_string(),
            summary: "raw failure output".to_string(),
            content:
                "[2026-04-03] level=info key=value\n[2026-04-03] payload={\"a\":1,\"b\":2}\n[2026-04-03] more={\"c\":3}"
                    .to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        }],
        RuntimeSkillWriteSource::Extraction,
    )
    .unwrap();
    assert_eq!(raw.accepted, 0);
    assert_eq!(
        raw.reports[0].reason,
        RuntimeSkillWriteReason::RawPayloadOrLog
    );

    let accepted_storage = StubSkillStorage::default();
    let accepted = write_governed_runtime_skills(
        &accepted_storage,
        &[RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Patch the release and verify the result".to_string(),
            content: "1. inspect release diff\n2. patch rollback guards\n3. verify logs"
                .to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        }],
        RuntimeSkillWriteSource::TaskLearning,
    )
    .unwrap();
    assert_eq!(accepted.accepted, 1);
    assert_eq!(
        accepted.reports[0].reason,
        RuntimeSkillWriteReason::ProceduralMemory
    );
    assert!(accepted_storage
        .list_names()
        .unwrap()
        .iter()
        .any(|name| name == "runtime_skill__release_patch_flow"));
}

#[test]
fn build_runtime_skill_block_does_not_count_selection_as_usage() {
    let storage = StubSkillStorage::default();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "archive_debug".to_string(),
            title: "Archive debug".to_string(),
            summary: "Inspect retrieval trace before trusting evidence.".to_string(),
            content: "- run memory_search\n- inspect retrieval_trace".to_string(),
            citations: vec!["turn_log:chat-1#req=req-1".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();
    let block =
        build_runtime_skill_recall_block(&storage, "看看 archive debug", Some("chat-1"), 1000, 400)
            .unwrap();
    assert!(block.contains("I can draw on an earlier method"));
    assert!(!block.contains("quality="));
    assert!(!block.contains("provenance="));
    assert!(!block.contains("turn_log:chat-1"));
    let record = parse_runtime_skill_record(
        "runtime_skill__archive_debug",
        &get_skill_content(&storage, "runtime_skill__archive_debug").unwrap(),
    )
    .unwrap();
    assert_eq!(record.use_count, 0);
    assert_eq!(record.last_used_at, None);
}

#[test]
fn governance_merges_duplicate_runtime_skills_into_canonical_record() {
    let storage = StubSkillStorage::default();
    let mut canonical = runtime_skill_record(
        "runtime_skill__wifi_setup",
        "wifi_setup",
        "Wi-Fi setup",
        "Bring Wi-Fi up before verification.",
        "- connect wifi\n- verify connectivity",
        100,
    );
    canonical.citations = vec!["transcript:chat-1#message=1".to_string()];
    canonical.quality_score = compute_runtime_skill_quality(&canonical);
    write_runtime_skill_record(&storage, &canonical).unwrap();

    let mut duplicate = runtime_skill_record(
        "runtime_skill__wifi_verification",
        "wifi setup",
        "Wi-Fi setup flow",
        "Bring Wi-Fi up before verification.",
        "- connect wifi\n- verify connectivity",
        120,
    );
    duplicate.citations = vec!["turn_log:chat-1#req=req-1".to_string()];
    duplicate.quality_score = compute_runtime_skill_quality(&duplicate);
    write_runtime_skill_record(&storage, &duplicate).unwrap();

    let outcome = govern_runtime_skills(&storage, 200).unwrap();
    assert_eq!(outcome.merged, 1);
    assert!(get_skill_content(&storage, "runtime_skill__wifi_verification").is_none());
    let merged = parse_runtime_skill_record(
        "runtime_skill__wifi_setup",
        &get_skill_content(&storage, "runtime_skill__wifi_setup").unwrap(),
    )
    .unwrap();
    assert!(merged
        .supersedes
        .iter()
        .any(|name| name == "runtime_skill__wifi_verification"));
    assert!(merged
        .component_topics
        .iter()
        .any(|topic| topic == "wifi_setup"));
    assert!(merged
        .component_topics
        .iter()
        .any(|topic| topic == "wifi setup"));
    assert_eq!(merged.citations.len(), 2);
}

#[test]
fn governance_prunes_stale_low_value_runtime_skills() {
    let storage = StubSkillStorage::default();
    let mut low_value = runtime_skill_record(
        "runtime_skill__temp_probe",
        "temp_probe",
        "Temp probe",
        "",
        "probe",
        1,
    );
    low_value.quality_score = compute_runtime_skill_quality(&low_value);
    write_runtime_skill_record(&storage, &low_value).unwrap();

    let outcome =
        govern_runtime_skills(&storage, RUNTIME_SKILL_STALE_AFTER_SECS.saturating_add(10)).unwrap();
    assert_eq!(outcome.pruned, 1);
    assert!(get_skill_content(&storage, "runtime_skill__temp_probe").is_none());
}

#[test]
fn runtime_skill_recall_can_suggest_composition() {
    let storage = StubSkillStorage::default();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "network_setup".to_string(),
            title: "Network setup".to_string(),
            summary: "Network setup checklist for bring-up.".to_string(),
            content: "- connect wifi\n- collect link status".to_string(),
            citations: vec!["transcript:chat-1#message=1".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "network_verification".to_string(),
            title: "Network verification".to_string(),
            summary: "Verification pass for setup and connectivity.".to_string(),
            content: "- inspect retrieval trace\n- verify connectivity".to_string(),
            citations: vec!["turn_log:chat-1#req=req-1".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 120,
        },
    )
    .unwrap();

    let block = build_runtime_skill_recall_block(
        &storage,
        "network setup verification",
        Some("chat-1"),
        200,
        480,
    )
    .unwrap();
    assert!(block.contains("I can combine Network setup and then Network verification."));
}

#[test]
fn runtime_skill_revision_records_genome_lineage_and_strategy_diff() {
    let storage = StubSkillStorage::default();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Patch the release and verify the result".to_string(),
            content: "1. inspect diff\n2. patch rollback guards\n3. verify logs".to_string(),
            citations: vec!["turn_log:chat-1#req=req-1".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Patch the release, then verify rollback and health signals".to_string(),
            content: "1. inspect diff and rollback blast radius\n2. patch rollback guards\n3. verify health signals and logs".to_string(),
            citations: vec!["turn_log:chat-1#req=req-2".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 160,
        },
    )
    .unwrap();

    let record = parse_runtime_skill_record(
        "runtime_skill__release_patch_flow",
        &get_skill_content(&storage, "runtime_skill__release_patch_flow").unwrap(),
    )
    .unwrap();
    assert_eq!(record.genome_lineage.len(), 2);
    assert_eq!(
        record.genome_lineage[0].disposition,
        RuntimeSkillGenomeDisposition::Superseded
    );
    assert_eq!(
        record.genome_lineage[1].disposition,
        RuntimeSkillGenomeDisposition::Active
    );
    assert_eq!(record.strategy_diffs.len(), 1);
    assert_eq!(
        record.strategy_diffs[0].change_kind,
        RuntimeSkillStrategyDiffKind::DoctrineRevision
    );
    assert!(record.strategy_diffs[0]
        .summary
        .contains("summary and procedure changed"));
}

#[test]
fn governance_retires_stale_validated_runtime_skill_instead_of_pruning() {
    let storage = StubSkillStorage::default();
    let mut record = runtime_skill_record(
        "runtime_skill__wifi_recovery",
        "wifi_recovery",
        "Wi-Fi recovery",
        "Recover Wi-Fi first, then validate the route.",
        "1. reconnect wifi\n2. validate route",
        1,
    );
    record.validated_success_count = 2;
    record.updated_at = 1;
    record.quality_score = compute_runtime_skill_quality(&record);
    write_runtime_skill_record(&storage, &record).unwrap();

    let outcome =
        govern_runtime_skills(&storage, RUNTIME_SKILL_STALE_AFTER_SECS.saturating_add(20)).unwrap();
    assert_eq!(outcome.pruned, 0);
    let record = parse_runtime_skill_record(
        "runtime_skill__wifi_recovery",
        &get_skill_content(&storage, "runtime_skill__wifi_recovery").unwrap(),
    )
    .unwrap();
    assert_eq!(record.status, RuntimeSkillStatus::Retired);
    assert_eq!(record.retired_at, Some(RUNTIME_SKILL_STALE_AFTER_SECS + 20));
    assert!(record
        .retirement_reason
        .contains("retired after proven lineage aged out"));
}

#[test]
fn doctrine_and_genome_snapshots_surface_stable_assets() {
    let storage = StubSkillStorage::default();
    upsert_runtime_skill(
        &storage,
        &RuntimeSkillWrite {
            name: String::new(),
            topic: "release_patch_flow".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Patch the release only after inspection, then verify health.".to_string(),
            content: "1. inspect diff\n2. patch rollback guards\n3. verify health".to_string(),
            citations: vec!["turn_log:chat-1#req=req-1".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        },
    )
    .unwrap();
    record_runtime_skill_outcomes(
        &storage,
        &[String::from("runtime_skill__release_patch_flow")],
        RuntimeSkillReuseOutcome::Succeeded,
        130,
        "final_answer",
    )
    .unwrap();

    let doctrine = build_runtime_skill_doctrine_snapshot(&storage);
    let genome = build_runtime_skill_genome_snapshot(&storage);

    assert_eq!(doctrine.total_clauses, 1);
    assert_eq!(doctrine.stable_clauses, 1);
    assert_eq!(genome.total_lineages, 1);
    assert_eq!(genome.retired_lineages, 0);
    assert_eq!(genome.total_diff_events, 0);
    assert!(doctrine.recent_clauses[0].clause.contains("verify health"));
}
