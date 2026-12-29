//! Unit and SQLite WAL / DeleteStrict integration tests for `ScopedStoragePlatform`,
//! all 39 `bm_core` store traits, `metric_events`, and `storage` parity additions.

use std::collections::BTreeMap;

use bm_core::agent::ActiveWorkStore;
use bm_core::feature_gate::ProfileId;
use bm_core::memory::authorization::SubjectAuthorityRoot;
use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, plan_long_term_memory_upsert,
    scoped_long_term_control_storage_key, AutonomyStrategy, CanonicalTurnDelta,
    ContinuityCapsuleDraft, ContinuityCapsuleKind, ContinuityCapsuleScopeKind,
    ContinuityCapsuleStore, ConversationKey, ConversationScope, ConversationTranscriptStore,
    CoreRevisionLedger, DerivedMemoryPlane, DerivedMemoryRef, ExecutionState, FeltSignificance,
    HostRefVisibility, IngressKind, InnerConflict, InnerLife, LongTermControlOperation,
    LongTermMemoryControlReadStore, LongTermMemoryDraft, LongTermMemoryEntryPlan,
    LongTermMemoryExtractionState, LongTermMemoryHeadManifest, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemoryReadStore, LongTermMemoryRetainedRevisionDigest,
    LongTermMemoryTombstone, LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, LongTermTombstoneScope, MemoryEvidenceAuthority,
    MemoryPrivacyClass, MemorySubjectVisibilityPolicy, MemoryTurnDeliveryStatus,
    MemoryTurnProtocol, MemoryTurnSource, MentalPrivacyState, OuterVoice, PrivateDocWorkspace,
    PrivateGardenStore, RelationshipConstitution, RelationshipPortfolio, RelationshipTopology,
    ScopedRecordStore, SelfAuthoredCore, SelfContinuity, SelfModel, SessionSummaryStore,
    SubjectDescriptor, SubjectRegistry, TemperamentContinuity, TranscriptAppendIntent,
    TranscriptAssistantMessage, TranscriptAttrEnvelope, TranscriptAttrGovernance,
    TranscriptAttrRedactionPolicy, TranscriptAttrScope, TranscriptAttrSource,
    TranscriptAttrSourceKind, TranscriptAttrTarget, TranscriptAttrValueKind,
    TranscriptConversationAlias, TranscriptEvidenceRef, TranscriptInputMessage,
    TranscriptTurnRecord, TurnContinuityEvidence, TurnContinuityEvidenceStore, TurnLedger,
    TurnLedgerStore, WorldSense, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
};
use bm_core::platform::Platform;
use bm_core::reminder::ReminderItem;
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleEngine, RuntimeLifecycleEvent,
    RuntimeLifecycleEventKind, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleReport, RuntimeLifecycleTrigger,
};
use bm_core::task::{TaskItem, TaskPriority, TaskQuery, TaskStatus, TaskStore};
use bm_core::task_execution::{
    TaskArtifact, TaskArtifactKind, TaskArtifactRecord, TaskArtifactStore, TaskLearningKind,
    TaskLearningRecord, TaskLearningRoute, TaskLearningStore, TaskPlan, TaskRun, TaskRunKind,
    TaskRunRecord, TaskRunStatus, TaskRunStore,
};
use serde_json::json;

use crate::runtime::metric_events::{materialize_metric_event_source, read_storage_metric_events};
use crate::runtime::recall_store::index::{
    ActiveTaskRunByChatIndex, ContinuityCapsuleScopeIndex, RecallIndexAddressKind,
    TaskLearningByChatIndex, TypedRecallIndex,
};
use crate::runtime::recall_store::index_archive::ArchiveRecallAddress;
use crate::runtime::recall_store::manifests::{
    ControlPlaneScopeEntry, ControlPlaneScopeManifest, CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::subject_authority_store::SubjectAuthorityStore;
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
use crate::storage::error::StoreRepairReport;
use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, StoreEventScope, StoreSnapshot, WriteBatch,
};

use super::{current_unix_secs, ScopedStoragePlatform};

fn host_profile() -> ProfileId {
    crate::runtime::test_host_profile()
}

fn open_in_memory_platform() -> ScopedStoragePlatform {
    let cfg = StoreBackendConfig::in_memory(host_profile())
        .unwrap()
        .with_event_scope(
            StoreEventScope::new("agent-a", "owner-a", "cli", "chat-1")
                .with_memory_space("space-a")
                .with_subject("subject:a"),
        );
    ScopedStoragePlatform::open(cfg).unwrap()
}

fn sample_turn_intent(
    space: &str,
    subject: &str,
    channel: &str,
    conv: &str,
    turn_id: &str,
    seq: u64,
    text: &str,
    ts: u64,
) -> TranscriptAppendIntent {
    let key = ConversationKey::new(space, channel, conv).unwrap();
    let delta = CanonicalTurnDelta {
        turn_id: turn_id.to_string(),
        subject: subject.to_string(),
        conversation: ConversationScope {
            channel: channel.to_string(),
            chat_id: conv.to_string(),
            conversation_id: Some(conv.to_string()),
        },
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: channel.to_string(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        input_messages: vec![TranscriptInputMessage::user(text).with_observed_at(ts)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant(format!("reply:{text}")).with_observed_at(ts + 1),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        actor: None,
        candidate_ids: Vec::new(),
    };
    let record = TranscriptTurnRecord::from_delta(&key, seq, &delta, Vec::new(), ts + 1).unwrap();
    TranscriptAppendIntent {
        record,
        conversation_alias: None,
    }
}

#[test]
fn storage_parity_helpers_and_snapshot_fingerprints_match_independent_golden_vectors() {
    // Independent hardcoded golden vectors (computed via Python SHA-256 against DeterministicSha256 framing).
    const GOLDEN_STATE_FP: &str = "060c2f7c06521a4727bf479cfbdd739d";
    const GOLDEN_EVENT_FP: &str = "70195742d28fc42513ebda017e43a78b";

    let cap = StoreCapacityBudget::embedded_sdk();
    let rt = cap.into_runtime_budget();
    assert_eq!(StoreCapacityBudget::from_runtime_budget(rt), cap);
    assert!(StoreCapacityBudget::full().admits_runtime_budget(rt));
    assert!(!cap.admits_runtime_budget(StoreCapacityBudget::full().into_runtime_budget()));

    let repair = StoreRepairReport::quota_pressure("kv", 513, 512, "put", true);
    assert!(repair.checked && !repair.repaired);
    assert!(repair.findings[0].contains("quota_exceeded plane=kv"));
    assert!(repair.findings[0].contains("pressure_after_import=true"));

    let p1 = open_in_memory_platform();
    let p2 = p1.with_scope(StoreEventScope::new("agent-b", "owner-b", "cli", "chat-2"));
    let p3 = open_in_memory_platform();
    assert!(p1.shares_storage_with(&p2));
    assert!(!p1.shares_storage_with(&p3));

    // Verify MemoryStoreEvent::authority_changed canonical event shape.
    let mut reg = SubjectRegistry::empty("space-golden");
    reg.upsert_subject(SubjectDescriptor::agent_persona(
        "subject:agent:alpha",
        "Alpha",
    ))
    .unwrap();
    let root: SubjectAuthorityRoot = SubjectAuthorityStore::initial_subject_root(reg).unwrap();
    let auth_ev = MemoryStoreEvent::authority_changed(&root, 1_700_000_000);
    assert_eq!(
        auth_ev.event_id,
        format!("subject-authority:{}", root.digest)
    );
    assert_eq!(auth_ev.kind, MemoryStoreEventKind::MemoryPolicy);
    assert_eq!(auth_ev.scope.memory_space_id, "space-golden");
    assert_eq!(auth_ev.content_hash, root.digest);
    assert_eq!(
        auth_ev.payload.get("revision").map(String::as_str),
        Some("1")
    );

    let golden_event = MemoryStoreEvent::new(
        "ev-golden-1",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("agent-g", "owner-g", "cli", "chat-g")
            .with_memory_space("space-g")
            .with_subject("subject:g"),
        1_700_000_000,
    )
    .with_plane("world_sense")
    .with_record_key("k1")
    .with_content_hash("sha256:00");

    let mut snap = StoreSnapshot {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        json: BTreeMap::new(),
        blobs: BTreeMap::new(),
        events: vec![golden_event],
    };
    snap.json
        .entry("world_sense".to_string())
        .or_default()
        .insert("k1".to_string(), json!({"a": 1}));
    snap.blobs
        .entry("memory".to_string())
        .or_default()
        .insert("MEMORY.md".to_string(), b"hello".to_vec());

    let report = snap.export_report();
    assert_eq!(report.schema_id, STORE_SCHEMA_ID);
    assert_eq!(report.json_docs, 1);
    assert_eq!(report.blobs, 1);
    assert_eq!(report.events, 1);
    assert_eq!(report.state_fingerprint, GOLDEN_STATE_FP);
    assert_eq!(report.event_fingerprint, GOLDEN_EVENT_FP);

    // Mutating blob bytes changes state_fingerprint while leaving event_fingerprint unchanged.
    let mut snap2 = snap.clone();
    snap2
        .blobs
        .get_mut("memory")
        .unwrap()
        .insert("MEMORY.md".to_string(), b"changed".to_vec());
    assert_ne!(snap2.state_fingerprint(), snap.state_fingerprint());
    assert_eq!(snap2.event_fingerprint(), snap.event_fingerprint());
}

#[test]
fn platform_keyed_blob_skill_memory_and_remind_stores_work_end_to_end() {
    let p = open_in_memory_platform();
    let plat: &dyn Platform = &p;
    assert_eq!(plat.memory_system_kind(), p.config().memory_system_kind());

    // StateFs
    let fs = plat.state_fs();
    fs.write("sub/a.bin", b"alpha").unwrap();
    fs.write("sub/b.bin", b"beta").unwrap();
    assert_eq!(
        fs.read("sub/a.bin").unwrap().as_deref(),
        Some(&b"alpha"[..])
    );
    assert_eq!(fs.list_dir("sub").unwrap(), vec!["a.bin", "b.bin"]);
    fs.remove("sub/a.bin").unwrap();
    assert_eq!(fs.list_dir("sub").unwrap(), vec!["b.bin"]);

    // SkillStorage + atomic SkillMetaStore
    let skills = plat.skill_storage();
    skills.write("deploy", b"# Deploy").unwrap();
    assert_eq!(skills.read("deploy").unwrap(), b"# Deploy");
    assert_eq!(skills.list_names().unwrap(), vec!["deploy"]);
    skills.remove("deploy").unwrap();
    assert!(skills.list_names().unwrap().is_empty());

    let meta = plat.skill_meta_store();
    meta.write_meta(&["a".into(), "b".into()], &["b".into()])
        .unwrap();
    assert_eq!(
        meta.read_meta().unwrap(),
        (vec!["a".into(), "b".into()], vec!["b".into()])
    );

    // MemoryStore maintains ArchiveRecallAddress atomically
    let mem = plat.memory_store();
    mem.set_memory("initial memory").unwrap();
    assert_eq!(mem.get_memory().unwrap(), "initial memory");
    mem.set_memory("updated memory").unwrap();
    assert_eq!(mem.get_memory().unwrap(), "updated memory");
    let mem_idx_key = ArchiveRecallAddress::key(
        "space-a",
        "subject:a",
        RecallIndexAddressKind::Blob,
        "memory",
        "MEMORY.md",
    )
    .unwrap();
    let raw_idx = p
        .storage()
        .get_json(ArchiveRecallAddress::NAMESPACE, &mem_idx_key)
        .unwrap()
        .expect("ArchiveRecallAddress must be persisted");
    let idx: ArchiveRecallAddress = serde_json::from_value(raw_idx).unwrap();
    assert_eq!(idx.revision, 2);
    assert_eq!(idx.entries.len(), 1);
    assert_eq!(idx.entries[0].revision, 2);

    mem.write_daily_note("2026-12-01.md", "day 1").unwrap();
    mem.write_daily_note("2026-12-02.md", "day 2").unwrap();
    assert_eq!(
        mem.list_daily_note_names(1).unwrap(),
        vec!["2026-12-02.md".to_string()]
    );
    assert_eq!(mem.get_daily_note("2026-12-01.md").unwrap(), "day 1");

    // Active KeyedJsonStore: ExecutionState, LongTermMemoryExtractionState, WorldSense
    let exec_store = plat.execution_state_store();
    let exec_state = ExecutionState::default();
    exec_store.set("chat-1", &exec_state).unwrap();
    assert_eq!(exec_store.get("chat-1").unwrap(), Some(exec_state));
    exec_store.clear("chat-1").unwrap();
    assert_eq!(exec_store.get("chat-1").unwrap(), None);

    let lt_ext = plat.long_term_memory_extraction_state_store();
    let ext_state = LongTermMemoryExtractionState::default();
    lt_ext.set("chat-1", &ext_state).unwrap();
    assert_eq!(lt_ext.get("chat-1").unwrap(), Some(ext_state));

    let ws_store = plat.world_sense_store();
    let ws = WorldSense::default();
    ws_store.set("subject:a", &ws).unwrap();
    assert_eq!(ws_store.get("subject:a").unwrap(), Some(ws));

    // RemindAtStore
    let rem = plat.remind_at_store();
    let r1 = ReminderItem {
        id: "r1".into(),
        channel: "cli".into(),
        chat_id: "chat-1".into(),
        at_unix_secs: 1000,
        context: "ping".into(),
        updated_at: 900,
    };
    let r2 = ReminderItem {
        id: "r2".into(),
        channel: "cli".into(),
        chat_id: "chat-1".into(),
        at_unix_secs: 2000,
        context: "later".into(),
        updated_at: 900,
    };
    rem.upsert(&r1).unwrap();
    rem.upsert(&r2).unwrap();
    assert_eq!(rem.get("cli", "chat-1", "r1").unwrap(), Some(r1.clone()));
    assert_eq!(rem.next_due_at().unwrap(), Some(1000));
    assert_eq!(rem.list_due(1500, 10).unwrap(), vec![r1.clone()]);
    assert_eq!(
        rem.list_upcoming("cli", "chat-1", 1500, 10).unwrap(),
        vec![r2]
    );
    assert!(rem.delete_due(&r1).unwrap());
    assert_eq!(rem.next_due_at().unwrap(), Some(2000));

    // RuntimeLifecycleEventSink & metric_events budget checks
    let sink = plat.runtime_lifecycle_event_sink();
    let now = current_unix_secs().max(1_700_000_000);
    let mode_input = RuntimeLifecycleModeInput {
        profile: host_profile(),
        ..RuntimeLifecycleModeInput::default()
    };
    let admission = RuntimeLifecycleEngine.admit(
        RuntimeLifecycleOperation::Maintain,
        RuntimeLifecycleTrigger::PostReply,
        mode_input,
    );
    let report =
        RuntimeLifecycleReport::from_admission(admission, now).finish_success(now, true, "ok");
    let lc_ev = RuntimeLifecycleEvent::from_report(
        RuntimeLifecycleEventKind::RuntimeLifecycle,
        RuntimeLifecycleEffect::RunMaintenance,
        &report,
        now,
    );
    sink.record_lifecycle_event(lc_ev).unwrap();
    let read_ok = read_storage_metric_events(p.storage(), StoreCapacityBudget::full()).unwrap();
    assert!(!read_ok.events.is_empty());
    let mut tiny_items = StoreCapacityBudget::full();
    tiny_items.event_log_max_items = 0;
    assert!(materialize_metric_event_source(&read_ok.events, tiny_items).is_err());
    let mut tiny_bytes = StoreCapacityBudget::full();
    tiny_bytes.snapshot_max_bytes = 8;
    assert!(materialize_metric_event_source(&read_ok.events, tiny_bytes).is_err());
}

#[test]
fn continuity_capsules_and_task_stores_maintain_recall_indexes_and_bridges() {
    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);

    // ContinuityCapsuleStore + ContinuityCapsuleScopeIndex + planners
    let draft = ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::WorkSession,
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: "chat-1".into(),
        source_channel: "cli".into(),
        source_chat_id: "chat-1".into(),
        topic: "Working state".into(),
        summary: "Checking storage rewrite".into(),
        next_step: "finish S-3a-1a".into(),
        observed_at: now,
        ..ContinuityCapsuleDraft::default()
    };
    let out = ContinuityCapsuleStore::upsert_many(&p, &[draft], now).unwrap();
    assert_eq!(out.upserted, 1);
    assert_eq!(ContinuityCapsuleStore::count(&p).unwrap(), 1);
    let listed = ContinuityCapsuleStore::list(&p, 10).unwrap();
    assert_eq!(listed.len(), 1);
    let cap_id = listed[0].capsule_id.clone();
    let stored_cap = ContinuityCapsuleStore::get(&p, &cap_id).unwrap().unwrap();
    assert_eq!(stored_cap.topic, "Working state");

    let scope_idx_key = ContinuityCapsuleScopeIndex::key(
        "space-a",
        "subject:a",
        ContinuityCapsuleScopeKind::Chat.label(),
        "chat-1",
    )
    .unwrap();
    assert!(p
        .storage()
        .get_json(ContinuityCapsuleScopeIndex::NAMESPACE, &scope_idx_key)
        .unwrap()
        .is_some());

    // Plan change & erase
    let (mut change, _) = bm_core::memory::plan_continuity_capsules(&listed, &[], now).unwrap();
    change.removals.push(cap_id);
    let change_plan = p.plan_continuity_capsule_changes(&[&change]).unwrap();
    assert!(!change_plan.mutations.is_empty());
    let (erased_count, erase_plan) = p.plan_erase_capsules().unwrap();
    assert_eq!(erased_count, 1);
    assert!(!erase_plan.mutations.is_empty());

    // TaskRunStore + ActiveWorkStore bridge + chat migration index update
    let mut run_rec = TaskRunRecord {
        run: TaskRun {
            run_id: "run-1".into(),
            kind: TaskRunKind::default(),
            source_channel: "cli".into(),
            source_chat_id: "chat-1".into(),
            user_request: "verify storage".into(),
            title: "Verify Storage".into(),
            status: TaskRunStatus::Running,
            current_step_id: "step-1".into(),
            planner_reason: String::new(),
            final_summary: String::new(),
            failure_reason: String::new(),
            plan_revision: 1,
            created_at: now,
            updated_at: now,
            finished_at: 0,
        },
        plan: TaskPlan {
            goal: "Verify storage".into(),
            completion_definition: "Zero errors".into(),
            risk_notes: Vec::new(),
            ordered_steps: Vec::new(),
        },
    };
    TaskRunStore::upsert(&p, &run_rec).unwrap();
    assert_eq!(
        TaskRunStore::list_active_for_chat(&p, "cli", "chat-1", 10)
            .unwrap()
            .len(),
        1
    );
    let active_work = ActiveWorkStore::get(&p, "chat-1").unwrap().unwrap();
    assert!(ActiveWorkStore::set(&p, "chat-1", &active_work).is_err());
    assert!(ActiveWorkStore::clear(&p, "chat-1").is_err());

    // Move run to chat-2 -> old chat-1 index cleared, chat-2 populated
    run_rec.run.source_chat_id = "chat-2".into();
    run_rec.run.updated_at = now + 5;
    TaskRunStore::upsert(&p, &run_rec).unwrap();
    assert!(TaskRunStore::list_active_for_chat(&p, "cli", "chat-1", 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        TaskRunStore::list_active_for_chat(&p, "cli", "chat-2", 10)
            .unwrap()
            .len(),
        1
    );
    let old_idx_key =
        ActiveTaskRunByChatIndex::build(1, "space-a", "cli", "chat-1", std::iter::empty())
            .unwrap()
            .physical_key;
    let old_idx: ActiveTaskRunByChatIndex = serde_json::from_value(
        p.storage()
            .get_json(ActiveTaskRunByChatIndex::NAMESPACE, &old_idx_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(old_idx.entries.is_empty());

    // TaskArtifactStore
    let art = TaskArtifactRecord {
        artifact: TaskArtifact {
            artifact_id: "art-1".into(),
            run_id: "run-1".into(),
            step_id: "step-1".into(),
            kind: TaskArtifactKind::Review,
            summary: "clean".into(),
            content_ref: "inline:1".into(),
            provenance: "test".into(),
            created_at: now,
        },
        content: "all clean".into(),
    };
    TaskArtifactStore::put(&p, &art).unwrap();
    assert_eq!(
        TaskArtifactStore::list_for_run(&p, "run-1", 10)
            .unwrap()
            .len(),
        1
    );
    assert!(TaskArtifactStore::delete(&p, "run-1", "art-1").unwrap());
    assert!(TaskArtifactStore::list_for_run(&p, "run-1", 10)
        .unwrap()
        .is_empty());

    // TaskLearningStore + chat migration
    let mut learn = TaskLearningRecord {
        learning_id: "learn-1".into(),
        source_channel: "cli".into(),
        source_chat_id: "chat-1".into(),
        run_id: "run-1".into(),
        step_id: String::new(),
        kind: TaskLearningKind::ReusableProcedure,
        route: TaskLearningRoute::default(),
        run_status: TaskRunStatus::Completed,
        topic: "preconditions".into(),
        summary: "Always pin preconditions".into(),
        content: "Pin preconditions on every write".into(),
        memory_kind: None,
        review_summary: String::new(),
        source_artifact_ids: Vec::new(),
        provenance: String::new(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: None,
        candidate_state_updated_at: 0,
        last_failure_reason: String::new(),
        observed_at: now,
    };
    TaskLearningStore::upsert(&p, &learn).unwrap();
    assert_eq!(
        TaskLearningStore::list_for_chat(&p, "cli", "chat-1", 10)
            .unwrap()
            .len(),
        1
    );
    learn.source_chat_id = "chat-2".into();
    learn.observed_at = now + 2;
    TaskLearningStore::upsert(&p, &learn).unwrap();
    assert!(TaskLearningStore::list_for_chat(&p, "cli", "chat-1", 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        TaskLearningStore::list_for_chat(&p, "cli", "chat-2", 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        TaskLearningStore::list_for_run(&p, "run-1", 10)
            .unwrap()
            .len(),
        1
    );
    let learn_idx_key =
        TaskLearningByChatIndex::build(1, "space-a", "cli", "chat-2", std::iter::empty())
            .unwrap()
            .physical_key;
    assert!(p
        .storage()
        .get_json(TaskLearningByChatIndex::NAMESPACE, &learn_idx_key)
        .unwrap()
        .is_some());
}

#[test]
fn all_19_sealed_and_retired_traits_fail_closed() {
    let p = open_in_memory_platform();

    fn assert_sealed_soul_store<T>(p: &ScopedStoragePlatform)
    where
        T: Default + PartialEq + std::fmt::Debug,
        ScopedStoragePlatform: ScopedRecordStore<T>,
    {
        assert_eq!(ScopedRecordStore::<T>::get(p, "k").unwrap(), None);
        let set_err = ScopedRecordStore::<T>::set(p, "k", &T::default()).unwrap_err();
        assert!(set_err.to_string().contains("verified_soul_view_required"));
        let clear_err = ScopedRecordStore::<T>::clear(p, "k").unwrap_err();
        assert!(clear_err
            .to_string()
            .contains("verified_soul_view_required"));
    }

    // 14 sealed Soul ScopedRecordStore<T> layers
    assert_sealed_soul_store::<SelfModel>(&p);
    assert_sealed_soul_store::<SelfAuthoredCore>(&p);
    assert_sealed_soul_store::<CoreRevisionLedger>(&p);
    assert_sealed_soul_store::<SelfContinuity>(&p);
    assert_sealed_soul_store::<RelationshipPortfolio>(&p);
    assert_sealed_soul_store::<RelationshipTopology>(&p);
    assert_sealed_soul_store::<OuterVoice>(&p);
    assert_sealed_soul_store::<AutonomyStrategy>(&p);
    assert_sealed_soul_store::<InnerLife>(&p);
    assert_sealed_soul_store::<FeltSignificance>(&p);
    assert_sealed_soul_store::<TemperamentContinuity>(&p);
    assert_sealed_soul_store::<InnerConflict>(&p);
    assert_sealed_soul_store::<MentalPrivacyState>(&p);
    assert_sealed_soul_store::<PrivateDocWorkspace>(&p);

    // Retired RelationshipConstitution layer
    assert_eq!(
        ScopedRecordStore::<RelationshipConstitution>::get(&p, "k").unwrap(),
        None
    );
    let rc_set_err = ScopedRecordStore::<RelationshipConstitution>::set(
        &p,
        "k",
        &RelationshipConstitution::default(),
    )
    .unwrap_err();
    assert!(rc_set_err
        .to_string()
        .contains("relationship_source_constitutions"));
    let rc_clear_err = ScopedRecordStore::<RelationshipConstitution>::clear(&p, "k").unwrap_err();
    assert!(rc_clear_err
        .to_string()
        .contains("relationship_source_constitutions"));

    // PrivateGardenStore: all 5 methods fail closed
    assert!(PrivateGardenStore::list(&p, "subject:a", 10).is_err());
    assert!(PrivateGardenStore::read(&p, "subject:a", "a.md").is_err());
    assert!(PrivateGardenStore::write(&p, "subject:a", "a.md", "hi", 1).is_err());
    assert!(PrivateGardenStore::move_doc(&p, "subject:a", "a.md", "b.md", 1).is_err());
    assert!(PrivateGardenStore::delete(&p, "subject:a", "a.md").is_err());

    // TurnContinuityEvidenceStore
    assert!(TurnContinuityEvidenceStore::list_recent(&p, "chat-1", 5)
        .unwrap()
        .is_empty());
    assert!(
        TurnContinuityEvidenceStore::append(&p, "chat-1", &TurnContinuityEvidence::default())
            .is_err()
    );
    assert!(TurnContinuityEvidenceStore::clear(&p, "chat-1").is_err());

    // TaskStore
    assert!(TaskStore::list(&p, "cli", "chat-1", TaskQuery::default())
        .unwrap()
        .is_empty());
    assert_eq!(TaskStore::get(&p, "cli", "chat-1", "t1").unwrap(), None);
    assert_eq!(TaskStore::next_due_at(&p).unwrap(), None);
    let task = TaskItem {
        id: "t1".into(),
        channel: "cli".into(),
        chat_id: "chat-1".into(),
        title: "t".into(),
        detail: String::new(),
        project: String::new(),
        status: TaskStatus::Open,
        priority: TaskPriority::Normal,
        due_at_unix_secs: 0,
        due_notified_at_unix_secs: 0,
        completed_at_unix_secs: 0,
        updated_at: 1,
    };
    assert!(TaskStore::upsert(&p, &task).is_err());
    assert!(TaskStore::delete(&p, "cli", "chat-1", "t1").is_err());
    assert!(TaskStore::mark_due_notified(&p, &task, 2).is_err());

    // TurnLedgerStore & SessionSummaryStore direct writes fail closed
    assert!(TurnLedgerStore::set(&p, "chat-1", &TurnLedger::default()).is_err());
    assert!(TurnLedgerStore::clear(&p, "chat-1").is_err());
    assert!(SessionSummaryStore::set(&p, "chat-1", "s").is_err());
    assert!(SessionSummaryStore::set_with_count(&p, "chat-1", "s", 1).is_err());

    #[cfg(feature = "nonproduction-replay-harness")]
    {
        let sess = p.session_store();
        assert!(sess.load_recent("chat-1", 10).unwrap().is_empty());
        assert_eq!(sess.message_count("chat-1").unwrap(), 0);
        assert!(sess.list_chat_ids().unwrap().is_empty());
        sess.clear("chat-1").unwrap();
        assert!(sess.append("chat-1", "user", "hi").is_err());
        assert!(sess.append_batch("chat-1", &[]).is_err());
    }
}

#[test]
fn transcript_adapter_and_maintenance_summary_round_trip_and_detect_concurrent_drift() {
    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let key = ConversationKey::new("space-a", "cli", "conv-1").unwrap();

    let intent1 = sample_turn_intent(
        "space-a",
        "subject:a",
        "cli",
        "conv-1",
        "turn-1",
        1,
        "hello",
        now,
    );
    ConversationTranscriptStore::append_turn_intent(&p, &intent1).unwrap();
    let intent2 = sample_turn_intent(
        "space-a",
        "subject:a",
        "cli",
        "conv-1",
        "turn-2",
        2,
        "world",
        now + 2,
    );
    ConversationTranscriptStore::append_turn_intent(&p, &intent2).unwrap();

    assert_eq!(
        ConversationTranscriptStore::canonical_conversation_counts(&p, &key, "subject:a").unwrap(),
        (2, 4)
    );
    assert_eq!(
        ConversationTranscriptStore::turn_count(&p, &key, "subject:a").unwrap(),
        2
    );
    let t1 = ConversationTranscriptStore::get_turn(&p, &key, "subject:a", "turn-1")
        .unwrap()
        .unwrap();
    assert_eq!(t1.sequence, 1);
    assert_eq!(
        ConversationTranscriptStore::list_turns(&p, &key, "subject:a", 10)
            .unwrap()
            .len(),
        2
    );
    let page1 =
        ConversationTranscriptStore::list_turns_page(&p, &key, "subject:a", None, 1).unwrap();
    assert_eq!(page1.turns.len(), 1);
    assert!(page1.has_more);
    let page2 = ConversationTranscriptStore::list_turns_page(
        &p,
        &key,
        "subject:a",
        page1.next_cursor.as_deref(),
        1,
    )
    .unwrap();
    assert_eq!(page2.turns.len(), 1);
    assert!(!page2.has_more);

    // Alias remember + resolve
    ConversationTranscriptStore::remember_conversation_alias(
        &p,
        &TranscriptConversationAlias {
            memory_space_id: "space-a".into(),
            mounted_subject_id: "subject:a".into(),
            channel_id: "cli".into(),
            conversation_id: "conv-1".into(),
            chat_id: "ext-thread-9".into(),
            updated_at: now + 3,
        },
    )
    .unwrap();
    assert_eq!(
        ConversationTranscriptStore::resolve_conversation_alias(
            &p,
            "space-a",
            "subject:a",
            "cli",
            "ext-thread-9",
        )
        .unwrap()
        .as_deref(),
        Some("conv-1")
    );

    // Attrs + derived refs + inspect_repair_records
    let attr = TranscriptAttrEnvelope {
        attr_id: "attr-1".into(),
        target: TranscriptAttrTarget {
            key: key.clone(),
            scope: TranscriptAttrScope::Turn,
            turn_id: "turn-1".into(),
            message_id: None,
        },
        key: "host.ui.pin".into(),
        value_kind: TranscriptAttrValueKind::JsonObject,
        schema_ref: None,
        value: json!({"pinned": true}),
        visibility: HostRefVisibility::HostUi,
        source: TranscriptAttrSource {
            writer: "subject:a".into(),
            source_kind: TranscriptAttrSourceKind::HostReported,
            written_at: now + 4,
            audit_reason: "pin".into(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 1024,
            redaction_policy: TranscriptAttrRedactionPolicy::FollowTranscript,
            export_allowed: false,
        },
        links: Vec::new(),
        created_at: now + 4,
        updated_at: now + 4,
    };
    let attr_rep =
        ConversationTranscriptStore::upsert_transcript_attrs(&p, &key, "subject:a", &[attr])
            .unwrap();
    assert_eq!(attr_rep.accepted_attrs.len(), 1);
    assert_eq!(
        ConversationTranscriptStore::list_transcript_attrs(&p, &key, "subject:a", Some("turn-1"))
            .unwrap()
            .len(),
        1
    );

    let derived = DerivedMemoryRef {
        plane: DerivedMemoryPlane::LongTerm,
        store_key: "lt-1".into(),
        subject_id: Some("subject:a".into()),
        source: TranscriptEvidenceRef {
            canonical_turn_digest: None,
            memory_space_id: "space-a".into(),
            subject_id: Some("subject:a".into()),
            channel_id: "cli".into(),
            conversation_id: "conv-1".into(),
            turn_id: "turn-1".into(),
            message_id: None,
            authority: None,
        },
        created_at: now + 5,
    };
    ConversationTranscriptStore::append_derived_memory_ref(&p, &key, &derived).unwrap();
    assert_eq!(
        ConversationTranscriptStore::list_derived_memory_refs(
            &p,
            &key,
            "subject:a",
            Some("turn-1"),
        )
        .unwrap()
        .len(),
        1
    );

    let inspect =
        ConversationTranscriptStore::inspect_repair_records(&p, &key, "subject:a").unwrap();
    assert_eq!(inspect.checked_turns, 2);
    assert_eq!(inspect.checked_attrs, 1);
    assert_eq!(inspect.checked_derived_refs, 1);
    assert!(inspect.issues.is_empty());

    // MaintenanceSummary: commits compaction checkpoint atomically and rejects concurrent head drift.
    let budget = p.storage().runtime_budget(now + 6);
    let maint = p
        .maintenance_summary_store(
            &key,
            "subject:a",
            "conv-1",
            "privacy-digest-v1".into(),
            None,
            None,
            budget.clone(),
        )
        .unwrap();
    maint
        .set_with_count("conv-1", "Summary through turn 2", 4)
        .unwrap();
    let read_back = maint.get_with_count("conv-1").unwrap().unwrap();
    assert_eq!(read_back.0, "Summary through turn 2");
    assert_eq!(
        SessionSummaryStore::get(&p, "conv-1").unwrap().as_deref(),
        Some("Summary through turn 2")
    );

    // Capturing a second MaintenanceSummary then appending turn-3 MUST conflict on commit!
    let stale_maint = p
        .maintenance_summary_store(
            &key,
            "subject:a",
            "conv-1",
            "privacy-digest-v1".into(),
            None,
            None,
            budget,
        )
        .unwrap();
    let intent3 = sample_turn_intent(
        "space-a",
        "subject:a",
        "cli",
        "conv-1",
        "turn-3",
        3,
        "drift",
        now + 10,
    );
    ConversationTranscriptStore::append_turn_intent(&p, &intent3).unwrap();
    assert!(
        stale_maint
            .set_with_count("conv-1", "Stale summary", 6)
            .is_err(),
        "MaintenanceSummary MUST reject commit when catalog head moved concurrently"
    );
}

#[test]
fn scoped_long_term_read_and_control_stores_verify_bindings_and_reject_tamper() {
    let p = open_in_memory_platform();
    let space = "space-a";
    let ts = 1_700_000_000;
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "tea preference".into(),
        content: "Prefers black tea".into(),
        keywords: vec!["tea".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat-1".into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec!["synthetic:tea".into()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(ts),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    };
    let entry = match plan_long_term_memory_upsert(None, &draft, ts, None) {
        LongTermMemoryEntryPlan::Created(entry) | LongTermMemoryEntryPlan::Updated(entry) => entry,
        other => panic!("expected Created/Updated LT entry, got {other:?}"),
    };
    let material = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry,
        ts,
        None,
        Vec::new(),
    )
    .unwrap();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        factual_owner_id: space.to_string(),
        owner_ref: material.owner_ref.clone(),
        current_revision: material.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: material.owner_revision,
            content_digest: material.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let owner_ref = head.owner_ref.clone();
    let entry_id = entry.id.clone();
    let head_key = long_term_version_head_key(space, space, &owner_ref).unwrap();
    let mat_key = long_term_version_material_key(space, space, &owner_ref, 1).unwrap();
    let scope_key = long_term_version_scope_manifest_key(space, space).unwrap();
    let binding = LongTermMemoryVersionHeadBinding::from_head(&head).unwrap();
    let manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
        space,
        space,
        1,
        vec![binding],
        Vec::new(),
    )
    .unwrap();

    p.storage()
        .commit(
            WriteBatch::new("seed-lt")
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: head_key,
                    value: serde_json::to_value(&head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: mat_key.clone(),
                    value: serde_json::to_value(&material).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: scope_key,
                    value: serde_json::to_value(&manifest).unwrap(),
                }),
        )
        .unwrap();

    let lt_read = p.scoped_long_term_memory_store(space, space);
    assert_eq!(lt_read.count().unwrap(), 1);
    assert_eq!(
        lt_read.get(&entry_id).unwrap().unwrap().content,
        "Prefers black tea"
    );
    assert_eq!(lt_read.recall("tea", Some("chat-1"), 5).unwrap().len(), 1);

    // Tamper material digest -> fail closed!
    let mut bad_mat = material.clone();
    bad_mat.content_digest = format!("sha256:{}", "aa".repeat(32));
    p.storage()
        .commit(
            WriteBatch::new("tamper-lt-mat").with_mutation(Mutation::PutJson {
                namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                key: mat_key,
                value: serde_json::to_value(&bad_mat).unwrap(),
            }),
        )
        .unwrap();
    assert!(lt_read.get(&entry_id).is_err());

    // ScopedLongTermMemoryControlReadStore positive + digest tamper negative
    let tomb = LongTermMemoryTombstone {
        schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
        tombstone_id: "tomb-1".into(),
        record_id: entry_id.clone(),
        operation: LongTermControlOperation::Delete,
        last_owner_revision: 1,
        last_source_revision: Some(1),
        previous_digest: material.content_digest.clone(),
        source_scope: LongTermTombstoneScope::from_entry(&entry, space).unwrap(),
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        reason: "user_requested".into(),
        factual_owner_id: space.to_string(),
        actor_subject_id: Some("subject:a".into()),
        memory_space_id: space.to_string(),
        created_at: ts,
    };
    tomb.validate_contract().unwrap();
    let tomb_key = scoped_long_term_control_storage_key(
        space,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &tomb.record_id,
    )
    .unwrap();
    let tomb_val = serde_json::to_value(&tomb).unwrap();
    let cp_entry = ControlPlaneScopeEntry::from_json(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &tomb_key,
        &tomb_val,
    )
    .unwrap();
    let cp_manifest = ControlPlaneScopeManifest::build(1, space, space, [cp_entry], 128).unwrap();
    p.storage()
        .commit(
            WriteBatch::new("seed-ctrl")
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE.into(),
                    key: tomb_key.clone(),
                    value: tomb_val,
                })
                .with_mutation(Mutation::PutJson {
                    namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: cp_manifest.physical_key.clone(),
                    value: serde_json::to_value(&cp_manifest).unwrap(),
                }),
        )
        .unwrap();

    let ctrl_read = p.scoped_long_term_control_read_store(space, space);
    assert_eq!(
        ctrl_read
            .get_long_term_control_tombstone(&entry_id)
            .unwrap()
            .unwrap()
            .record_id,
        entry_id
    );
    assert_eq!(
        ctrl_read
            .list_long_term_control_tombstones(10)
            .unwrap()
            .len(),
        1
    );

    // Mutating tombstone without updating manifest digest -> fail closed!
    let mut bad_tomb = tomb;
    bad_tomb.reason = "tampered".into();
    p.storage()
        .commit(
            WriteBatch::new("tamper-ctrl").with_mutation(Mutation::PutJson {
                namespace: LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE.into(),
                key: tomb_key,
                value: serde_json::to_value(&bad_tomb).unwrap(),
            }),
        )
        .unwrap();
    assert!(ctrl_read.list_long_term_control_tombstones(10).is_err());
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_wal_and_delete_strict_round_trip_and_metric_event_reader() {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::runtime::metric_events::read_sqlite_metric_events;
    use crate::storage::error::SqliteJournalMode;

    static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    for mode in [SqliteJournalMode::Wal, SqliteJournalMode::DeleteStrict] {
        let unique = format!(
            "bm-s3a1a-test-{}-{}-{}",
            std::process::id(),
            mode.as_str(),
            DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let dir_path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir_path).unwrap();
        let _guard = TempDirGuard(dir_path.clone());
        let db_path = dir_path.join("adapter.sqlite");

        let cfg = StoreBackendConfig::sqlite(&db_path, host_profile())
            .unwrap()
            .with_sqlite_journal_mode(mode)
            .with_event_scope(
                StoreEventScope::new("agent-s", "owner-s", "cli", "chat-s")
                    .with_memory_space("space-s")
                    .with_subject("subject:s"),
            );
        let p = ScopedStoragePlatform::open(cfg).unwrap();
        p.memory_store()
            .set_memory("persisted across sqlite")
            .unwrap();
        assert_eq!(
            p.memory_store().get_memory().unwrap(),
            "persisted across sqlite"
        );

        let metrics = read_sqlite_metric_events(&db_path, StoreCapacityBudget::full()).unwrap();
        assert_eq!(metrics.events.len(), 1);
        assert!(metrics.accounted_snapshot_bytes > 0);

        let mut tiny_items = StoreCapacityBudget::full();
        tiny_items.event_log_max_items = 0;
        assert!(read_sqlite_metric_events(&db_path, tiny_items).is_err());

        let mut tiny_bytes = StoreCapacityBudget::full();
        tiny_bytes.snapshot_max_bytes = 8;
        assert!(read_sqlite_metric_events(&db_path, tiny_bytes).is_err());
    }
}

#[test]
fn recall_owner_scope_bindings_verify_clean_and_reject_cross_subject_hijack() {
    use crate::runtime::recall_store::verify::RecallDomainVerifier;
    use crate::storage::backend::DomainMaintenanceHook;

    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);

    // Populate all 4 recall-indexed adapters.
    p.memory_store().set_memory("bound to subject a").unwrap();
    p.memory_store()
        .write_daily_note("2026-12-10.md", "daily bound to a")
        .unwrap();
    let draft = ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::WorkSession,
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: "chat-1".into(),
        source_channel: "cli".into(),
        source_chat_id: "chat-1".into(),
        topic: "Bound capsule".into(),
        summary: "Verify binding".into(),
        next_step: "verify".into(),
        observed_at: now,
        ..ContinuityCapsuleDraft::default()
    };
    ContinuityCapsuleStore::upsert_many(&p, &[draft], now).unwrap();
    let run_rec = TaskRunRecord {
        run: TaskRun {
            run_id: "run-bound-1".into(),
            kind: TaskRunKind::default(),
            source_channel: "cli".into(),
            source_chat_id: "chat-1".into(),
            user_request: "verify".into(),
            title: "Bound run".into(),
            status: TaskRunStatus::Running,
            current_step_id: "s1".into(),
            planner_reason: String::new(),
            final_summary: String::new(),
            failure_reason: String::new(),
            plan_revision: 1,
            created_at: now,
            updated_at: now,
            finished_at: 0,
        },
        plan: TaskPlan {
            goal: "verify".into(),
            completion_definition: "clean".into(),
            risk_notes: Vec::new(),
            ordered_steps: Vec::new(),
        },
    };
    TaskRunStore::upsert(&p, &run_rec).unwrap();
    let learn = TaskLearningRecord {
        learning_id: "learn-bound-1".into(),
        source_channel: "cli".into(),
        source_chat_id: "chat-1".into(),
        run_id: "run-bound-1".into(),
        step_id: String::new(),
        kind: TaskLearningKind::ReusableProcedure,
        route: TaskLearningRoute::default(),
        run_status: TaskRunStatus::Completed,
        topic: "binding".into(),
        summary: "binding summary".into(),
        content: "binding content".into(),
        memory_kind: None,
        review_summary: String::new(),
        source_artifact_ids: Vec::new(),
        provenance: String::new(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: None,
        candidate_state_updated_at: 0,
        last_failure_reason: String::new(),
        observed_at: now,
    };
    TaskLearningStore::upsert(&p, &learn).unwrap();

    // RecallDomainVerifier MUST return zero findings across all 4 adapters.
    let findings = p
        .storage()
        .with_snapshot(|snap| RecallDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(
        findings.is_empty(),
        "expected zero RecallDomainVerifier findings, got: {findings:?}"
    );

    // A second mounted subject MUST NOT hijack MEMORY.md or daily notes owned by subject:a.
    let subject_b = p.with_scope(
        StoreEventScope::new("agent-b", "owner-a", "cli", "chat-1")
            .with_memory_space("space-a")
            .with_subject("subject:b"),
    );
    let err_mem = subject_b.memory_store().set_memory("hijack").unwrap_err();
    assert!(
        err_mem.to_string().contains("another exact subject scope"),
        "expected cross-subject hijack rejection for MEMORY.md, got: {err_mem}"
    );
    let err_daily = subject_b
        .memory_store()
        .write_daily_note("2026-12-10.md", "hijack")
        .unwrap_err();
    assert!(
        err_daily
            .to_string()
            .contains("another exact subject scope"),
        "expected cross-subject hijack rejection for daily note, got: {err_daily}"
    );
}

#[test]
fn visit_activity_rows_streams_without_truncation_and_first_catalog_source_finds_turn() {
    use bm_core::memory::{
        PrivateFactScope, SubjectScopedRuntime, TranscriptActivityQuery, TranscriptReplayView,
        TranscriptSearchLifecycle, TranscriptUtcRange,
    };

    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let mut reg = SubjectRegistry::empty("space-a");
    reg.upsert_subject(SubjectDescriptor::agent_persona("subject:a", "Subject A"))
        .unwrap();
    let mut rt = SubjectScopedRuntime::single_agent_default("space-a", "agent-a", None).unwrap();
    rt.memory_space_id = "space-a".into();
    rt.mounted_subject_id = "subject:a".into();
    rt.actor_subject_id = "subject:a".into();
    let scope = PrivateFactScope::resolve(&reg, &rt).unwrap();

    let key = ConversationKey::new("space-a", "cli", "conv-stream").unwrap();
    for seq in 1..=4u64 {
        let mut intent = sample_turn_intent(
            "space-a",
            "subject:a",
            "cli",
            "conv-stream",
            &format!("turn-s-{seq}"),
            seq,
            &format!("stream message {seq}"),
            now + seq * 10,
        );
        intent.record.source_scope = Some(Box::new(scope.clone()));
        ConversationTranscriptStore::append_turn_intent(&p, &intent).unwrap();
    }

    let query = TranscriptActivityQuery {
        key: key.clone(),
        lifecycle: TranscriptSearchLifecycle::ActiveOnly,
        ranges: vec![TranscriptUtcRange::new(now, now + 100).unwrap()],
    };
    let mut visited = 0usize;
    let (_head, truncated) = ConversationTranscriptStore::visit_transcript_activity(
        &p,
        "subject:a",
        &query,
        &mut |_, _| {
            visited += 1;
            Ok(())
        },
    )
    .unwrap();
    assert!(!truncated, "pure streaming visitor must not self-truncate");
    assert_eq!(visited, 8, "4 turns * 2 messages each must all be visited");

    let (_head, matched, first) = ConversationTranscriptStore::first_catalog_source(
        &p,
        &scope,
        &query,
        TranscriptReplayView::ModelContext,
    )
    .unwrap();
    assert!(matched);
    assert!(first.is_some());
}

#[test]
fn maintenance_summary_fails_closed_on_corrupt_checkpoint_and_tight_budget() {
    use crate::runtime::transcript_store::keys::catalog_head_key;
    use crate::storage::schema::COMPACTION_CHECKPOINT_NAMESPACE;

    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let key = ConversationKey::new("space-a", "cli", "conv-maint").unwrap();
    let intent = sample_turn_intent(
        "space-a",
        "subject:a",
        "cli",
        "conv-maint",
        "turn-m-1",
        1,
        "checkpoint body",
        now,
    );
    ConversationTranscriptStore::append_turn_intent(&p, &intent).unwrap();

    // Seed corrupt checkpoint JSON -> MaintenanceSummary MUST fail closed rather than overwriting.
    let cp_key = catalog_head_key(&key, "subject:a");
    p.storage()
        .commit(
            WriteBatch::new("seed-corrupt-cp").with_mutation(Mutation::PutJson {
                namespace: COMPACTION_CHECKPOINT_NAMESPACE.into(),
                key: cp_key.clone(),
                value: json!({"corrupt": true}),
            }),
        )
        .unwrap();
    let budget = p.storage().runtime_budget(now + 1);
    let maint = p
        .maintenance_summary_store(
            &key,
            "subject:a",
            "conv-maint",
            "privacy-v1".into(),
            None,
            None,
            budget.clone(),
        )
        .unwrap();
    let corrupt_err = maint
        .set_with_count("conv-maint", "Summary over corrupt cp", 2)
        .unwrap_err();
    assert!(
        corrupt_err
            .to_string()
            .contains("corrupt compaction checkpoint"),
        "expected fail-closed corrupt checkpoint error, got: {corrupt_err}"
    );

    // Clear corrupt doc, then enforce over-capacity budget rejection.
    p.storage()
        .commit(
            WriteBatch::new("clear-corrupt-cp").with_mutation(Mutation::DeleteJson {
                namespace: COMPACTION_CHECKPOINT_NAMESPACE.into(),
                key: cp_key,
            }),
        )
        .unwrap();
    let mut oversized_budget = budget.clone();
    oversized_budget.store_budget.kv_max_entries = p.capacity().kv_max_entries + 1;
    let over_maint = p
        .maintenance_summary_store(
            &key,
            "subject:a",
            "conv-maint",
            "privacy-v1".into(),
            None,
            None,
            oversized_budget,
        )
        .unwrap();
    assert!(over_maint
        .set_with_count("conv-maint", "Over budget summary", 2)
        .is_err());

    let mut tiny_bytes_budget = budget;
    tiny_bytes_budget.store_budget.snapshot_max_bytes = 32;
    let tiny_maint = p
        .maintenance_summary_store(
            &key,
            "subject:a",
            "conv-maint",
            "privacy-v1".into(),
            None,
            None,
            tiny_bytes_budget,
        )
        .unwrap();
    assert!(tiny_maint
        .set_with_count("conv-maint", "Exceeds tiny snapshot byte cap", 2)
        .is_err());
}

#[test]
fn transcript_lifecycle_request_cascades_across_planes_atomically() {
    use bm_core::memory::{
        canonical_turn_learning_digest, subject_working_continuity_key,
        AdmittedAgentToolEvidenceV1, ContinuityPulseKind, EpisodicContinuityPulseV1,
        MemoryMutationOperationIdentity, MemoryMutationOperationKind, PostTurnLearningEvidenceV3,
        ProceduralFeedbackAuthorityV2, ProceduralFeedbackJobV2, ProceduralLearningWorkV1,
        ProceduralProducerClaimsV1, ProceduralProducerPrincipalV1, ProceduralProducerScopeV1,
        ProceduralProducerSourceAuthorityV1, ProceduralProducerSpecV1, ProceduralProducerStateV1,
        ProceduralProducerToolV1, ProceduralReconciliationTriggerV1, ProceduralSourceSensitivity,
        ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1, SubjectWorkingContinuityV1,
        ToolExecutionFactV1, ToolExecutionOutcome, ToolObservationDigest,
        TranscriptLifecycleRequest, TranscriptLifecycleTransition,
        POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION, SUBJECT_WORKING_CONTINUITY_NAMESPACE,
        SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION,
    };
    use bm_core::skills::{AgentToolRegistryRef, AgentToolRegistryScope};

    use crate::runtime::procedural_store::producer::control_procedural_producer;
    use crate::runtime::procedural_store::{
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    };

    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let space = "space-a";
    let subject = "subject:a";
    let channel = "cli";
    let chat = "chat-1";
    let conv_id = "conv-cascade";
    let turn_id = "turn-cascade-1";

    let spec = ProceduralProducerSpecV1 {
        method_evaluators: Vec::new(),
        binding_id: "prod-cascade".into(),
        scope: ProceduralProducerScopeV1 {
            memory_space_id: space.into(),
            mounted_subject_id: subject.into(),
            channel_id: channel.into(),
            chat_id: chat.into(),
        },
        principal: ProceduralProducerPrincipalV1::LocalCapability {
            capability_id: "exec-cascade".into(),
        },
        source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
        claims: ProceduralProducerClaimsV1 {
            method_learning_materials: false,
            method_adoptions: false,
            method_task_evaluations: false,
            execution_facts: true,
            method_declarations: false,
            usage_feedback: true,
            source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
        },
        tools: vec![ProceduralProducerToolV1 {
            registry_ref: AgentToolRegistryRef {
                registry_id: "reg-a".into(),
                fingerprint: "fp-a".into(),
                scope: AgentToolRegistryScope::Global,
            },
            tool_id: "tool-a".into(),
            schema_fingerprint: "schema-v1".into(),
        }],
        source_config_ref: "synthetic-cascade".into(),
    };
    let prod_op = MemoryMutationOperationIdentity::new(
        "op-cascade-prod",
        space,
        subject,
        "governor-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let (prod_binding, _, _) = control_procedural_producer(
        p.storage(),
        p.event_scope(),
        &p.storage().runtime_budget(now),
        prod_op,
        spec,
        ProceduralProducerStateV1::Active,
        None,
        now,
        &[],
    )
    .unwrap();

    let key = ConversationKey::new(space, channel, conv_id).unwrap();
    let delta = CanonicalTurnDelta {
        turn_id: turn_id.into(),
        subject: subject.into(),
        conversation: ConversationScope {
            channel: channel.into(),
            chat_id: chat.into(),
            conversation_id: Some(conv_id.into()),
        },
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: channel.into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        input_messages: vec![TranscriptInputMessage::user("secret work").with_observed_at(now)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("done").with_observed_at(now + 1),
        )],
        tool_observations: vec![ToolObservationDigest {
            observation_id: "obs-c1".into(),
            call_id: "call-c1".into(),
            tool_name: "tool-a".into(),
            summary: "ok".into(),
            external_content: false,
        }],
        external_content_used: false,
        actor: None,
        candidate_ids: Vec::new(),
    };
    let mut evidence = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: Some(format!("sha256:{}", "b".repeat(64))),
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        conversation_id: conv_id.into(),
        turn_id: turn_id.into(),
        canonical_turn_digest: canonical_turn_learning_digest(&delta).unwrap(),
        tool_call_count: 1,
        selection_receipt: None,
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: vec![AdmittedAgentToolEvidenceV1 {
            registry_ref: AgentToolRegistryRef {
                registry_id: "reg-a".into(),
                fingerprint: "fp-a".into(),
                scope: AgentToolRegistryScope::Global,
            },
            tool_id: "tool-a".into(),
            schema_fingerprint: "schema-v1".into(),
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: "obs-c1".into(),
                call_id: "call-c1".into(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(now),
                completed_at: Some(now),
            }],
            method_evidence: Vec::new(),
            submitted_method_count: 0,
            rejected_methods: Vec::new(),
        }],
        authority: ProceduralFeedbackAuthorityV2::Producer {
            producer_revision: prod_binding.revision_ref().unwrap(),
            source_authority: prod_binding.spec.source_authority.clone(),
            confirmation: None,
        },
        learning_evidence_digest: String::new(),
    };
    evidence.learning_evidence_digest = evidence.canonical_digest().unwrap();
    let p_budget = p.storage().runtime_budget(current_unix_secs());
    p.procedural_store()
        .prepare_procedural_selection_authority(space, now + 1, &p_budget)
        .unwrap();
    let prod_head: bm_core::memory::ProceduralProducerHeadV1 = p
        .storage()
        .with_snapshot(|snap| {
            let raw = snap
                .get_json(
                    crate::runtime::recall_store::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                    &prod_binding.revision_ref().unwrap().binding_key,
                )?
                .unwrap();
            bm_core::compact_runtime::json::from_value(raw)
                .map_err(|e| bm_core::Error::config("test", e.to_string()))
        })
        .unwrap();
    let intake_proof = crate::runtime::procedural_store::selection::ProceduralIntakeProof {
        store_authority_digest: format!("sha256:{}", "6".repeat(64)),
        store_incarnation: p
            .procedural_store()
            .procedural_store_incarnation(space)
            .unwrap(),
        current_head: prod_head,
        evidence: evidence.clone(),
        source_preconditions: Vec::new(),
    };
    let record = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        1,
        &delta,
        Vec::new(),
        Some(evidence),
        now + 1,
    )
    .unwrap();
    p.transcript_store()
        .append_authorized_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record,
                conversation_alias: None,
            },
            None,
            Some(&intake_proof),
            Vec::new(),
            None,
        )
        .unwrap();

    // Seed SubjectWorkingContinuityV1 referencing the target turn + one unrelated turn.
    let swc_key = subject_working_continuity_key(space, subject);
    let swc = SubjectWorkingContinuityV1 {
        schema_version: SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION,
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        updated_at: now + 2,
        pulses: vec![
            EpisodicContinuityPulseV1 {
                pulse_id: "ep:withdrawn".into(),
                kind: ContinuityPulseKind::UserExchange,
                source_channel_id: channel.into(),
                source_conversation_id: conv_id.into(),
                source_turn_id: turn_id.into(),
                source_sequence: 1,
                actor_speaker_id: Some("user".into()),
                relationship_id: None,
                observed_at: now,
                situation_gist: "to be retracted".into(),
                outcome_or_commitment: "none".into(),
            },
            EpisodicContinuityPulseV1 {
                pulse_id: "ep:kept".into(),
                kind: ContinuityPulseKind::UserExchange,
                source_channel_id: channel.into(),
                source_conversation_id: conv_id.into(),
                source_turn_id: "turn-other".into(),
                source_sequence: 2,
                actor_speaker_id: Some("user".into()),
                relationship_id: None,
                observed_at: now + 1,
                situation_gist: "must remain".into(),
                outcome_or_commitment: "kept".into(),
            },
        ],
    };
    p.storage()
        .commit(
            WriteBatch::new("seed-swc").with_mutation(Mutation::PutJson {
                namespace: SUBJECT_WORKING_CONTINUITY_NAMESPACE.into(),
                key: swc_key.clone(),
                value: serde_json::to_value(&swc).unwrap(),
            }),
        )
        .unwrap();

    // Execute DeleteRaw via ConversationTranscriptStore::apply_lifecycle_request (uses SdkTranscriptLifecycleHooks).
    let req = TranscriptLifecycleRequest {
        key: key.clone(),
        turn_id: Some(turn_id.into()),
        transition: TranscriptLifecycleTransition::DeleteRaw,
        reason: "user_erase".into(),
        requested_by: subject.into(),
        requested_at: now + 5,
    };
    let rep = ConversationTranscriptStore::apply_lifecycle_request(&p, subject, &req).unwrap();
    assert_eq!(rep.affected_turns, 1);

    // 1. Working continuity retracted the deleted turn and kept the unrelated pulse.
    let updated_swc: SubjectWorkingContinuityV1 = serde_json::from_value(
        p.storage()
            .get_json(SUBJECT_WORKING_CONTINUITY_NAMESPACE, &swc_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(updated_swc.pulses.len(), 1);
    assert_eq!(updated_swc.pulses[0].pulse_id, "ep:kept");

    // 2. ProceduralSubjectValidityRootV1 advanced to epoch 2 with a TranscriptLifecycle Reconcile job!
    let root_key = ProceduralSubjectScopeV1 {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
    }
    .root_key()
    .unwrap();
    let root: ProceduralSubjectValidityRootV1 = serde_json::from_value(
        p.storage()
            .get_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &root_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(root.validity_epoch, 2);
    let rec_ref = root
        .retained_work
        .last()
        .expect("reconciliation work enqueued");
    let rec_job: ProceduralFeedbackJobV2 = serde_json::from_value(
        p.storage()
            .get_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &rec_ref.job_id)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    match rec_job.work {
        ProceduralLearningWorkV1::Reconcile { source } => match source.trigger {
            ProceduralReconciliationTriggerV1::TranscriptLifecycle {
                operation,
                turn_id: trig_turn,
                transition,
                ..
            } => {
                assert_eq!(
                    operation.operation_kind(),
                    MemoryMutationOperationKind::ProceduralLifecycle
                );
                assert_eq!(trig_turn, turn_id);
                assert_eq!(transition, TranscriptLifecycleTransition::DeleteRaw);
            }
            other => panic!("expected TranscriptLifecycle trigger, got {other:?}"),
        },
        other => panic!("expected Reconcile work, got {other:?}"),
    }
}

#[cfg(feature = "sqlite-store")]
#[test]
fn read_sqlite_metric_events_hardening_foreign_wal_symlinks_and_oversized_event_id() {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::runtime::metric_events::read_sqlite_metric_events;
    use crate::storage::error::SqliteJournalMode;

    static HARDEN_SEQ: AtomicU64 = AtomicU64::new(1);
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let unique = format!(
        "bm-s3a1a-harden-{}-{}",
        std::process::id(),
        HARDEN_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let root = std::env::temp_dir().join(unique);
    let real_dir = root.join("real");
    std::fs::create_dir_all(&real_dir).unwrap();
    let _guard = TempDirGuard(root.clone());

    // 1. Foreign WAL SQLite database MUST be rejected BEFORE rusqlite open so zero -wal/-shm sidecars appear.
    let foreign_db = real_dir.join("foreign.sqlite");
    {
        let conn = rusqlite::Connection::open(&foreign_db).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; CREATE TABLE dummy(x INT); INSERT INTO dummy VALUES (1);",
        )
        .unwrap();
    }
    let foreign_wal = PathBuf::from(format!("{}-wal", foreign_db.display()));
    let foreign_shm = PathBuf::from(format!("{}-shm", foreign_db.display()));
    assert!(!foreign_wal.exists() && !foreign_shm.exists());

    let foreign_err =
        read_sqlite_metric_events(&foreign_db, StoreCapacityBudget::full()).unwrap_err();
    assert!(
        foreign_err
            .to_string()
            .contains("sqlite_store_open_preflight"),
        "expected sqlite_store_open_preflight error for foreign WAL DB, got: {foreign_err}"
    );
    assert!(
        !foreign_wal.exists() && !foreign_shm.exists(),
        "reading a foreign WAL DB must not create -wal/-shm sidecars"
    );

    // 2. Valid Beetle Memory WAL database.
    let db_path = real_dir.join("adapter.sqlite");
    let cfg = StoreBackendConfig::sqlite(&db_path, host_profile())
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal)
        .with_event_scope(
            StoreEventScope::new("agent-h", "owner-h", "cli", "chat-h")
                .with_memory_space("space-h")
                .with_subject("subject:h"),
        );
    let p = ScopedStoragePlatform::open(cfg).unwrap();
    p.memory_store().set_memory("hardening test").unwrap();
    drop(p);

    // 3. Unix symlink rules: directory alias allowed, direct database file symlink rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let alias_dir = root.join("alias_dir");
        symlink(&real_dir, &alias_dir).unwrap();
        let aliased = read_sqlite_metric_events(
            &alias_dir.join("adapter.sqlite"),
            StoreCapacityBudget::full(),
        )
        .unwrap();
        assert!(!aliased.events.is_empty());

        let file_link = root.join("link.sqlite");
        symlink(&db_path, &file_link).unwrap();
        let link_err =
            read_sqlite_metric_events(&file_link, StoreCapacityBudget::full()).unwrap_err();
        assert!(
            link_err.to_string().contains("sqlite_store_open_preflight"),
            "expected sqlite_store_open_preflight for direct DB symlink, got: {link_err}"
        );
    }

    // 4. Oversized event_id row (octet_length(event_id) > octet_length(payload_json)) MUST fail closed.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let huge_id = "x".repeat(4096);
        conn.execute(
            "UPDATE bm_events SET event_id = ?1 WHERE seq = (SELECT min(seq) FROM bm_events)",
            [huge_id],
        )
        .unwrap();
    }
    let oversized_err =
        read_sqlite_metric_events(&db_path, StoreCapacityBudget::full()).unwrap_err();
    assert!(
        oversized_err
            .to_string()
            .contains("exceeds payload byte bound"),
        "expected oversized event_id rejection, got: {oversized_err}"
    );
}

#[test]
fn scoped_adapter_events_use_canonical_hex32_and_populate_delete_content_hash() {
    use bm_core::compact_runtime::digest::sha256_bytes_hex32;

    let p = open_in_memory_platform();
    let exec_state = ExecutionState::default();
    let exec_json = bm_core::compact_runtime::json::to_value(&exec_state).unwrap();
    let expected_json_hash =
        sha256_bytes_hex32(&bm_core::compact_runtime::json::to_vec(&exec_json).unwrap());
    let blob_bytes = b"canonical-before-image-blob";
    let expected_blob_hash = sha256_bytes_hex32(blob_bytes);

    let plat: &dyn Platform = &p;
    plat.execution_state_store()
        .set("chat-hash", &exec_state)
        .unwrap();
    plat.execution_state_store().clear("chat-hash").unwrap();
    plat.state_fs().write("hash.bin", blob_bytes).unwrap();
    plat.state_fs().remove("hash.bin").unwrap();

    let events = p
        .storage()
        .with_snapshot(|snap| snap.read_events())
        .unwrap();
    let json_put = events
        .iter()
        .find(|e| {
            e.kind == MemoryStoreEventKind::MemoryWrite
                && e.plane == "execution_state"
                && e.record_key == "chat-hash"
        })
        .expect("json put event");
    let json_del = events
        .iter()
        .find(|e| {
            e.kind == MemoryStoreEventKind::MemoryDelete
                && e.plane == "execution_state"
                && e.record_key == "chat-hash"
        })
        .expect("json delete event");
    let blob_put = events
        .iter()
        .find(|e| {
            e.kind == MemoryStoreEventKind::MemoryWrite
                && e.plane == "state_fs"
                && e.record_key == "hash.bin"
        })
        .expect("blob put event");
    let blob_del = events
        .iter()
        .find(|e| {
            e.kind == MemoryStoreEventKind::MemoryDelete
                && e.plane == "state_fs"
                && e.record_key == "hash.bin"
        })
        .expect("blob delete event");

    assert_eq!(json_put.content_hash, expected_json_hash);
    assert_eq!(json_del.content_hash, expected_json_hash);
    assert_eq!(blob_put.content_hash, expected_blob_hash);
    assert_eq!(blob_del.content_hash, expected_blob_hash);
    assert_eq!(expected_json_hash.len(), 32);
    assert!(!json_put.content_hash.starts_with("sha256:"));
}

#[test]
fn transcript_withdrawal_succeeds_atomically_when_long_term_memory_cites_turn() {
    use bm_core::memory::{TranscriptLifecycleRequest, TranscriptLifecycleTransition};

    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let space = "space-a";
    let subject = "subject:a";
    let key = ConversationKey::new(space, "cli", "conv-lt-cite").unwrap();
    let intent = sample_turn_intent(
        space,
        subject,
        "cli",
        "conv-lt-cite",
        "turn-lt-1",
        1,
        "factual source turn",
        now,
    );
    ConversationTranscriptStore::append_turn_intent(&p, &intent).unwrap();

    // Seed an active LongTermMemoryEntry whose transcript_sources cites turn-lt-1.
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "cited fact".into(),
        content: "Backed by turn-lt-1".into(),
        keywords: vec!["cited".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("conv-lt-cite".into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec!["synthetic:cited".into()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(now),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    };
    let mut entry = match plan_long_term_memory_upsert(None, &draft, now, None) {
        LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("expected Created/Updated LT entry, got {other:?}"),
    };
    let ev_ref = TranscriptEvidenceRef::from_turn(&intent.record);
    entry.supporting_citations = vec![ev_ref.display_citation()];
    entry.transcript_sources.push(ev_ref);
    let material = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry,
        now,
        None,
        Vec::new(),
    )
    .unwrap();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: material.owner_ref.clone(),
        current_revision: material.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: material.owner_revision,
            content_digest: material.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let head_key = long_term_version_head_key(space, space, &head.owner_ref).unwrap();
    let mat_key = long_term_version_material_key(space, space, &head.owner_ref, 1).unwrap();
    let scope_key = long_term_version_scope_manifest_key(space, space).unwrap();
    let binding = LongTermMemoryVersionHeadBinding::from_head(&head).unwrap();
    let manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
        space,
        space,
        1,
        vec![binding],
        Vec::new(),
    )
    .unwrap();
    p.storage()
        .commit(
            WriteBatch::new("seed-cited-lt")
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: head_key,
                    value: serde_json::to_value(&head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: mat_key,
                    value: serde_json::to_value(&material).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: scope_key,
                    value: serde_json::to_value(&manifest).unwrap(),
                }),
        )
        .unwrap();

    let req = TranscriptLifecycleRequest {
        key,
        turn_id: Some("turn-lt-1".into()),
        transition: TranscriptLifecycleTransition::DeleteRaw,
        reason: "user_erase".into(),
        requested_by: subject.into(),
        requested_at: now + 5,
    };
    let report = ConversationTranscriptStore::apply_lifecycle_request(&p, subject, &req).unwrap();
    assert_eq!(report.affected_turns, 1);
    let findings = p
        .storage()
        .with_snapshot(|s| {
            crate::storage::backend::DomainMaintenanceHook::verify_domain(
                &crate::runtime::recall_store::verify::RecallDomainVerifier,
                s,
            )
        })
        .unwrap();
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn transcript_withdrawal_updating_soul_with_visual_perception_keeps_perception_graph_clean() {
    use crate::runtime::perception_store::archive_and_verify::PerceptionDomainVerifier;
    use crate::runtime::perception_store::{
        PerceptionDeliveryEvidenceV1, PerceptionEpisodeEvidenceV1,
        PERCEPTION_EPISODE_SCHEMA_VERSION,
    };
    use crate::runtime::procedural_store::{
        authority_key, ProceduralSelectionAuthority, PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
    };
    use crate::runtime::soul_store::keys::{
        subject_soul_scope_key, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
    };
    use crate::storage::backend::DomainMaintenanceHook;
    use bm_core::memory::{
        canonical_turn_learning_digest, merge_subject_soul_source_lineage_v1,
        AttributionConfidence, MemoryTurnProjectionReceiptV2, PerceptionModality,
        PerceptionRetentionCeiling, PerceptionScope, PerceptionSourceKey, PerceptionSourceKind,
        PerceptionSourceRef, PerceptionTime, PostTurnLearningEvidenceV3,
        ProceduralApplicabilityContextV1, ProceduralFeedbackAuthorityV2,
        ProceduralProjectionIdentityV1, SoulTurnSourceAdmissionV1, SoulTurnSourcePurposeV1,
        SubjectAttribution, SubjectSoulExpectedStateV1, SubjectSoulOwnerV1,
        SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1,
        SubjectSoulReadViewV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
        TranscriptLifecycleRequest, TranscriptLifecycleTransition, VisualClassification,
        VisualEvidenceOrigin, VisualObservation, VisualObservationUncertainty, VisualSensitivity,
        POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION, PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
    };

    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let space = "space-a";
    let subject = "subject:a";
    let soul_id = "soul-vis-1";
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        soul_id: soul_id.into(),
    };
    let scope_key = subject_soul_scope_key(space, subject, soul_id).unwrap();

    // 1. Persist an authorized visual perception episode.
    let p_source = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-a".into(),
        device_id: Some("cam-0".into()),
        source_id: "visual-a".into(),
        source_generation: 1,
    };
    let p_scope = PerceptionScope {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        session_id: "sess-vis".into(),
        turn_id: Some("turn-vis-other".into()),
        step_id: None,
    };
    let perc_store = p.perception_store();
    perc_store
        .register_source_authorization(
            &p_scope,
            &p_source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            p.event_scope().clone(),
            "tx-vis-auth".into(),
            now,
        )
        .unwrap();
    let episode = PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        source: p_source.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: "ep-soul-1".into(),
        input_id: "in-1".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-0".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        audio_free_video_sha256: None,
        observation: Some(VisualObservation {
            scope: p_scope,
            source_key: p_source,
            revoke_epoch: 0,
            input_id: "in-1".into(),
            observed_at_unix_ms: Some(1_000),
            text: "A blue notebook on the desk.".into(),
            search_terms: vec!["notebook".into(), "desk".into()],
            uncertainty: VisualObservationUncertainty::Low,
            evidence_origin: VisualEvidenceOrigin::BeetleInference {
                provider_id: "vision-test".into(),
                request_receipt_digest: format!("sha256:{}", "d".repeat(64)),
                inference_digest: format!("sha256:{}", "e".repeat(64)),
            },
            classification: VisualClassification {
                subject_attribution: SubjectAttribution::VerifiedCurrentUser,
                attribution_confidence: AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: VisualSensitivity::Ordinary,
                minor_present: false,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["ev-1".into()],
                conflicting_evidence: false,
            },
        }),
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: "in-1".into(),
            packet_id: "pkt-1".into(),
            turn_id: "turn-vis-other".into(),
            final_request_sha256: format!("sha256:{}", "a".repeat(64)),
            sent_media_sha256: format!("sha256:{}", "b".repeat(64)),
            receipt_sha256: format!("sha256:{}", "c".repeat(64)),
        }),
        media: None,
    };
    let (_, visual_ref) = perc_store
        .persist_perception_episode(
            episode,
            None,
            p.event_scope().clone(),
            "tx-ep-soul".into(),
            now + 1,
        )
        .unwrap();

    // 2. Read pristine Soul certificate, persist selection authority, and append admitted turn.
    let budget = p.storage().runtime_budget(now + 2);
    let pristine = p
        .soul_store()
        .read_verified_subject_soul(
            space,
            soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.into(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .unwrap();
    let SubjectSoulReadOutcomeV1::ImplicitUnseeded {
        closure_certificate_digest,
        ..
    } = pristine.outcome
    else {
        panic!("expected ImplicitUnseeded");
    };
    let sel_auth = ProceduralSelectionAuthority::fresh(space, now + 2).unwrap();
    p.storage()
        .commit(
            WriteBatch::new("seed-sel-auth").with_mutation(Mutation::PutJson {
                namespace: PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE.into(),
                key: authority_key(space),
                value: serde_json::to_value(&sel_auth).unwrap(),
            }),
        )
        .unwrap();

    let key = ConversationKey::new(space, "cli", "conv-soul-vis").unwrap();
    let delta = CanonicalTurnDelta {
        turn_id: "turn-soul-1".into(),
        subject: subject.into(),
        conversation: ConversationScope {
            channel: "cli".into(),
            chat_id: "chat-1".into(),
            conversation_id: Some("conv-soul-vis".into()),
        },
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "cli".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        input_messages: vec![TranscriptInputMessage::user("soul input").with_observed_at(now + 2)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("noted").with_observed_at(now + 3),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        actor: None,
        candidate_ids: Vec::new(),
    };
    let mut receipt = MemoryTurnProjectionReceiptV2 {
        soul_source_admission: Some(SoulTurnSourceAdmissionV1 {
            purpose: SoulTurnSourcePurposeV1::Growth,
            owner: owner.clone(),
            basis: SubjectSoulExpectedStateV1::PristineAbsent {
                closure_certificate_digest: closure_certificate_digest.clone(),
            },
        }),
        schema_version: PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
        receipt_ref: String::new(),
        signing_key_id: String::new(),
        issued_at: now + 2,
        expires_at: now + 2 + 86_400,
        identity: ProceduralProjectionIdentityV1 {
            projection_id: "proj-soul-vis".into(),
            memory_space_id: space.into(),
            mounted_subject_id: subject.into(),
            channel: "cli".into(),
            chat_id: "chat-1".into(),
            conversation_id: "conv-soul-vis".into(),
            turn_id: "turn-soul-1".into(),
        },
        applicability: ProceduralApplicabilityContextV1::try_new(None, None, None).unwrap(),
        standard_agent_skills: Vec::new(),
        runtime_skills: Vec::new(),
        agent_tool_experiences: Vec::new(),
        task_learnings: Vec::new(),
        selection_digest: String::new(),
        delivery_digest: format!("sha256:{}", "a".repeat(64)),
        authority_tag: String::new(),
    };
    sel_auth.sign(&mut receipt).unwrap();
    let mut evidence = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: None,
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        conversation_id: "conv-soul-vis".into(),
        turn_id: "turn-soul-1".into(),
        canonical_turn_digest: canonical_turn_learning_digest(&delta).unwrap(),
        tool_call_count: 0,
        selection_receipt: Some(receipt),
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: Vec::new(),
        authority: ProceduralFeedbackAuthorityV2::Empty,
        learning_evidence_digest: String::new(),
    };
    evidence.learning_evidence_digest = evidence.canonical_digest().unwrap();
    let turn_rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        1,
        &delta,
        Vec::new(),
        Some(evidence),
        now + 3,
    )
    .unwrap();
    ConversationTranscriptStore::append_turn_intent(
        &p,
        &TranscriptAppendIntent {
            record: turn_rec.clone(),
            conversation_alias: None,
        },
    )
    .unwrap();

    // Append turn-soul-2 (seq 2) bound to the live visual perception episode + its TranscriptTurn edge.
    let mut delta2 = delta.clone();
    delta2.turn_id = "turn-soul-2".into();
    delta2.input_messages =
        vec![TranscriptInputMessage::user("saw notebook").with_observed_at(now + 3)];
    delta2.assistant_messages = vec![TranscriptAssistantMessage::complete(
        TranscriptInputMessage::assistant("remembered notebook").with_observed_at(now + 4),
    )];
    let mut receipt2 = MemoryTurnProjectionReceiptV2 {
        soul_source_admission: Some(SoulTurnSourceAdmissionV1 {
            purpose: SoulTurnSourcePurposeV1::Growth,
            owner: owner.clone(),
            basis: SubjectSoulExpectedStateV1::PristineAbsent {
                closure_certificate_digest: closure_certificate_digest.clone(),
            },
        }),
        schema_version: PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
        receipt_ref: String::new(),
        signing_key_id: String::new(),
        issued_at: now + 3,
        expires_at: now + 3 + 86_400,
        identity: ProceduralProjectionIdentityV1 {
            projection_id: "proj-soul-vis-2".into(),
            memory_space_id: space.into(),
            mounted_subject_id: subject.into(),
            channel: "cli".into(),
            chat_id: "chat-1".into(),
            conversation_id: "conv-soul-vis".into(),
            turn_id: "turn-soul-2".into(),
        },
        applicability: ProceduralApplicabilityContextV1::try_new(None, None, None).unwrap(),
        standard_agent_skills: Vec::new(),
        runtime_skills: Vec::new(),
        agent_tool_experiences: Vec::new(),
        task_learnings: Vec::new(),
        selection_digest: String::new(),
        delivery_digest: format!("sha256:{}", "b".repeat(64)),
        authority_tag: String::new(),
    };
    sel_auth.sign(&mut receipt2).unwrap();
    let mut evidence2 = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: None,
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        conversation_id: "conv-soul-vis".into(),
        turn_id: "turn-soul-2".into(),
        canonical_turn_digest: canonical_turn_learning_digest(&delta2).unwrap(),
        tool_call_count: 0,
        selection_receipt: Some(receipt2),
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: Vec::new(),
        authority: ProceduralFeedbackAuthorityV2::Empty,
        learning_evidence_digest: String::new(),
    };
    evidence2.learning_evidence_digest = evidence2.canonical_digest().unwrap();
    let mut turn2_rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        2,
        &delta2,
        Vec::new(),
        Some(evidence2),
        now + 4,
    )
    .unwrap();
    let asst2_seq = turn2_rec.assistant_messages[0].message.sequence;
    turn2_rec.perception_source_uses = vec![bm_core::memory::TranscriptPerceptionSourceUseV1 {
        source: visual_ref.clone(),
        first_affected_assistant_sequence: asst2_seq,
        delivery: bm_core::memory::PerceptionReplyEvidenceV1::HostAttested {
            receipt_digest: format!("sha256:{}", "c".repeat(64)),
        },
    }];
    ConversationTranscriptStore::append_turn_intent(
        &p,
        &TranscriptAppendIntent {
            record: turn2_rec.clone(),
            conversation_alias: None,
        },
    )
    .unwrap();
    let turn2_key =
        bm_core::memory::TranscriptTurnHeader::storage_key_for(&key, subject, "turn-soul-2");
    let turn2_hdr: bm_core::memory::TranscriptTurnHeader = serde_json::from_value(
        p.storage()
            .get_json(
                crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &turn2_key,
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let turn2_digest = bm_core::memory::CanonicalTurnCommitmentV1::from_turn_header(&turn2_hdr)
        .unwrap()
        .perception_dependent_digest(turn2_hdr.lifecycle_state)
        .unwrap();
    let ep_key = crate::runtime::perception_store::perception_episode_storage_key(
        space,
        subject,
        &visual_ref.source,
        &visual_ref.episode_id,
    )
    .unwrap();
    let turn_dep_root = bm_core::memory::PerceptionSourceDependentsRootV1::new(
        visual_ref.clone(),
        vec![bm_core::memory::PerceptionSourceDependentEdgeV1 {
            kind: bm_core::memory::PerceptionSourceDependentKindV1::TranscriptTurn,
            memory_space_id: space.into(),
            subject_id: subject.into(),
            relationship_id: None,
            owner_key: turn2_key,
            owner_revision: Some(turn2_hdr.turn_seq),
            content_digest: turn2_digest,
        }],
    )
    .unwrap();
    p.storage()
        .commit(
            WriteBatch::new("seed-turn2-vis-edge").with_mutation(Mutation::PutJson {
                namespace: crate::runtime::perception_store::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                    .into(),
                key: ep_key.clone(),
                value: bm_core::compact_runtime::json::to_value(&turn_dep_root).unwrap(),
            }),
        )
        .unwrap();

    // 3. Seed TWO Souls under the same (space, subject):
    //    - `soul-vis-1`: Founding rev 1 + Adopted rev 2 (`SubjectSoulRevisionMaterialV1` citing turn-soul-2 + visual_ref)
    //      + SelfModel layer citing turn-soul-1 (manifest_revision = 3).
    //    - `soul-vis-sibling`: Founding rev 1 + Adopted rev 2 citing turn-soul-2 + visual_ref (manifest_revision = 2).
    let tx1_src = SubjectSoulSourceRefV1::from_transcript(&turn_rec).unwrap();
    let tx2_src = SubjectSoulSourceRefV1::from_transcript(&turn2_rec).unwrap();
    let vis_src = SubjectSoulSourceRefV1::from_perception(visual_ref).unwrap();
    let merged_vis =
        merge_subject_soul_source_lineage_v1(&owner, [&[tx2_src, vis_src][..]]).unwrap();

    let (primary_mat2_key, primary_manifest_before) = seed_soul_with_visual_revision(
        &p,
        &owner,
        &closure_certificate_digest,
        &merged_vis,
        Some(&tx1_src),
        now + 4,
    );
    let sibling_owner = SubjectSoulOwnerV1 {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        soul_id: "soul-vis-sibling".into(),
    };
    let sib_pristine = p
        .soul_store()
        .read_verified_subject_soul(
            space,
            &sibling_owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.into(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .unwrap();
    let SubjectSoulReadOutcomeV1::ImplicitUnseeded {
        closure_certificate_digest: sib_cert,
        ..
    } = sib_pristine.outcome
    else {
        panic!("expected sibling ImplicitUnseeded");
    };
    let sib_scope_key = subject_soul_scope_key(space, subject, &sibling_owner.soul_id).unwrap();
    let (sib_mat2_key, sib_manifest_before) =
        seed_soul_with_visual_revision(&p, &sibling_owner, &sib_cert, &merged_vis, None, now + 4);

    // Explicitly verify BOTH Souls have live SoulRevision + SoulRoot edges BEFORE withdrawal.
    let root_before: bm_core::memory::PerceptionSourceDependentsRootV1 = serde_json::from_value(
        p.storage()
            .get_json(
                crate::runtime::perception_store::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                &ep_key,
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(root_before.edges.iter().any(|e| {
        e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRevision
            && e.owner_key == primary_mat2_key
            && e.owner_revision == Some(2)
    }));
    assert!(root_before.edges.iter().any(|e| {
        e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRoot
            && e.owner_key == scope_key
            && e.owner_revision == Some(primary_manifest_before.manifest_revision)
            && e.content_digest == format!("sha256:{}", primary_manifest_before.closure_digest)
    }));
    assert!(root_before.edges.iter().any(|e| {
        e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRevision
            && e.owner_key == sib_mat2_key
            && e.owner_revision == Some(2)
    }));
    assert!(root_before.edges.iter().any(|e| {
        e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRoot
            && e.owner_key == sib_scope_key
            && e.owner_revision == Some(sib_manifest_before.manifest_revision)
    }));
    let before_findings = p
        .storage()
        .with_snapshot(|snap| PerceptionDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(
        before_findings.is_empty(),
        "baseline PerceptionDomainVerifier findings: {before_findings:?}"
    );

    // 4. DeleteRaw turn-soul-1 -> withdraws SelfModel on soul-vis-1 (manifest_revision 3 -> 4),
    //    refreshes soul-vis-1's SoulRoot edge, and MUST preserve soul-vis-sibling's edges!
    let req = TranscriptLifecycleRequest {
        key,
        turn_id: Some("turn-soul-1".into()),
        transition: TranscriptLifecycleTransition::DeleteRaw,
        reason: "user_erase".into(),
        requested_by: subject.into(),
        requested_at: now + 6,
    };
    ConversationTranscriptStore::apply_lifecycle_request(&p, subject, &req).unwrap();

    let updated_manifest: SubjectSoulScopeManifestV1 = serde_json::from_value(
        p.storage()
            .get_json(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &scope_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        updated_manifest.manifest_revision,
        primary_manifest_before.manifest_revision + 1
    );
    assert!(updated_manifest.source_review.pending.is_some());

    let root_after: bm_core::memory::PerceptionSourceDependentsRootV1 = serde_json::from_value(
        p.storage()
            .get_json(
                crate::runtime::perception_store::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                &ep_key,
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(
        root_after.edges.iter().any(|e| {
            e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRoot
                && e.owner_key == scope_key
                && e.owner_revision == Some(updated_manifest.manifest_revision)
                && e.content_digest == format!("sha256:{}", updated_manifest.closure_digest)
        }),
        "primary SoulRoot edge must refresh to new manifest_revision and closure_digest"
    );
    assert!(
        root_after.edges.iter().any(|e| {
            e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRevision
                && e.owner_key == primary_mat2_key
                && e.owner_revision == Some(2)
        }),
        "primary SoulRevision edge must remain present"
    );
    assert!(
        root_after.edges.iter().any(|e| {
            e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRoot
                && e.owner_key == sib_scope_key
                && e.owner_revision == Some(sib_manifest_before.manifest_revision)
        }) && root_after.edges.iter().any(|e| {
            e.kind == bm_core::memory::PerceptionSourceDependentKindV1::SoulRevision
                && e.owner_key == sib_mat2_key
                && e.owner_revision == Some(2)
        }),
        "untouched sibling soul_id SoulRoot and SoulRevision edges must remain intact"
    );
    let after_findings = p
        .storage()
        .with_snapshot(|snap| PerceptionDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(
        after_findings.is_empty(),
        "PerceptionDomainVerifier MUST stay clean after Soul withdrawal, got: {after_findings:?}"
    );
}

fn seed_soul_with_visual_revision(
    p: &ScopedStoragePlatform,
    owner: &bm_core::memory::SubjectSoulOwnerV1,
    closure_certificate_digest: &str,
    visual_lineage: &[bm_core::memory::SubjectSoulSourceRefV1],
    layer_tx_source: Option<&bm_core::memory::SubjectSoulSourceRefV1>,
    ts: u64,
) -> (String, bm_core::memory::SubjectSoulScopeManifestV1) {
    use crate::runtime::perception_store::withdrawal::append_perception_soul_source_closure_in_snapshot;
    use crate::runtime::soul_store::keys::{
        soul_layer_key, subject_soul_revision_material_key, subject_soul_scope_key,
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
    };
    use crate::storage::types::WritePrivilege;
    use bm_core::memory::{
        append_core_revision_record, plan_subject_soul_generation_layer_delta_v1,
        plan_subject_soul_provision_v1, plan_subject_soul_self_authored_revision_v1,
        CoreRevisionOutcome, CoreRevisionRecord, SelfAuthoredCoreRefreshPlanV1,
        SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1,
        SubjectSoulGenerationLayerAuthorityV1, SubjectSoulGenerationLayerBasisV1,
        SubjectSoulGenerationLayerDeltaPlanV1, SubjectSoulGenerationLayerIntentV1,
        SubjectSoulGenerationLayerKindV1, SubjectSoulGenerationLayerMutationV1,
        SubjectSoulManifestAddressV1, SubjectSoulOwnedDocumentV1, SubjectSoulProvisionIntentV1,
        SubjectSoulProvisionPlanV1, SubjectSoulRevisionAddressBindingsV1,
        SubjectSoulRevisionEvidenceV1, SubjectSoulRevisionOriginV1,
        SubjectSoulSelfAuthoredCommitPlanV1, SubjectSoulSelfAuthoredPostImageAddressesV1,
        SubjectSoulSelfAuthoredRevisionBasisV1, SubjectSoulVerifiedSnapshotV1,
    };

    let scope_key =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id).unwrap();
    let mat1_key = subject_soul_revision_material_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        1,
        1,
    )
    .unwrap();
    let mat2_key = subject_soul_revision_material_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        1,
        2,
    )
    .unwrap();

    let SubjectSoulProvisionPlanV1::Commit {
        head: f_head,
        manifest: f_manifest,
        material: f_mat,
        core: f_core,
        core_document: f_core_doc,
        revision_ledger: f_ledger,
        revision_ledger_document: f_ledger_doc,
        ..
    } = plan_subject_soul_provision_v1(
        owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: format!("op-found-{}", owner.soul_id),
            human_actor_subject_id: "subject:human:owner".into(),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("curious and careful".into()),
                    non_negotiables: vec!["Respect explicit consent.".into()],
                    boundary_doctrine: Some("Do not widen another subject's boundaries.".into()),
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(ts),
        },
        &SubjectSoulExpectedStateV1::PristineAbsent {
            closure_certificate_digest: closure_certificate_digest.into(),
        },
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: mat1_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: scope_key.clone(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: scope_key.clone(),
            },
        }),
        ts,
    )
    .unwrap()
    else {
        panic!("expected Founding commit");
    };
    let founded = SubjectSoulVerifiedSnapshotV1 {
        head: *f_head,
        manifest: *f_manifest,
        current_material: Some(*f_mat.clone()),
        current_core: Some(*f_core.clone()),
        current_core_document: Some(*f_core_doc),
        current_revision_ledger: Some(*f_ledger.clone()),
        current_revision_ledger_document: Some(*f_ledger_doc),
    };

    let mut next_core = (*f_core).clone();
    next_core.revision += 1;
    next_core.supersedes_revision = Some(1);
    next_core.identity_anchor = "Visual observation informs steady reflection.".into();
    next_core.updated_at = ts + 1;
    next_core.last_reviewed_at = ts + 1;
    let decision = CoreRevisionRecord {
        based_on_revision: 1,
        resulting_revision: 2,
        source_layers: vec!["turn_persona_evidence".into()],
        outcome: CoreRevisionOutcome::Adopted,
        evidence_summary: vec!["visual observation".into()],
        reviewed_at: ts + 1,
        ..CoreRevisionRecord::default()
    };
    let refresh = SelfAuthoredCoreRefreshPlanV1::Adopt {
        expected_prior: bm_core::memory::compute_self_authored_core_expected_prior_v1(
            Some(&f_core),
            &f_ledger,
        )
        .unwrap(),
        next_core: Box::new(next_core),
        next_ledger: append_core_revision_record((*f_ledger).clone(), decision),
        origin: SubjectSoulRevisionOriginV1::SelfGovernedRevision,
        proposal_ref: format!("prop-{}", owner.soul_id),
        source_refs: vec!["turn_persona_evidence".into()],
    };
    let SubjectSoulSelfAuthoredCommitPlanV1::Adopt {
        post_head: r2_head,
        post_manifest: r2_manifest,
        material: r2_mat,
        core: r2_core,
        core_document: r2_core_doc,
        revision_ledger: r2_ledger,
        revision_ledger_document: r2_ledger_doc,
        ..
    } = plan_subject_soul_self_authored_revision_v1(
        owner,
        &SubjectSoulSelfAuthoredRevisionBasisV1::Verified {
            snapshot: Box::new(founded),
        },
        &refresh,
        &SubjectSoulRevisionEvidenceV1 {
            lawful_founding: None,
            source_lineage: visual_lineage.to_vec(),
            source_review: None,
        },
        Some(&SubjectSoulSelfAuthoredPostImageAddressesV1::Adopt {
            revision: Box::new(SubjectSoulRevisionAddressBindingsV1 {
                material: SubjectSoulManifestAddressV1 {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                    physical_key: mat2_key.clone(),
                },
                core: SubjectSoulManifestAddressV1 {
                    namespace: "self_authored_core".into(),
                    physical_key: scope_key.clone(),
                },
                revision_ledger: SubjectSoulManifestAddressV1 {
                    namespace: "core_revision_ledger".into(),
                    physical_key: scope_key.clone(),
                },
            }),
        }),
        ts + 1,
    )
    .unwrap()
    else {
        panic!("expected Rev 2 Adopt");
    };

    let mut final_head = *r2_head;
    let mut final_manifest = *r2_manifest;
    let mut extra_layer: Option<(String, String, SubjectSoulOwnedDocumentV1)> = None;
    if let Some(tx_src) = layer_tx_source {
        let snap_r2 = SubjectSoulVerifiedSnapshotV1 {
            head: final_head.clone(),
            manifest: final_manifest.clone(),
            current_material: Some(*r2_mat.clone()),
            current_core: Some(*r2_core),
            current_core_document: Some(*r2_core_doc.clone()),
            current_revision_ledger: Some(*r2_ledger),
            current_revision_ledger_document: Some(*r2_ledger_doc.clone()),
        };
        let sm_ns = SubjectSoulGenerationLayerKindV1::SelfModel.canonical_namespace();
        let sm_key = soul_layer_key(owner, sm_ns, "current").unwrap();
        let sm_doc = SubjectSoulOwnedDocumentV1::new(
            owner,
            1,
            Some(2),
            &SubjectSoulManifestAddressV1 {
                namespace: sm_ns.into(),
                physical_key: sm_key.clone(),
            },
            &json!({"note": "derived from turn-soul-1"}),
        )
        .unwrap()
        .with_source_lineage(vec![tx_src.clone()])
        .unwrap();
        let SubjectSoulGenerationLayerDeltaPlanV1::Commit {
            post_head,
            post_manifest,
            ..
        } = plan_subject_soul_generation_layer_delta_v1(
            owner,
            &SubjectSoulGenerationLayerBasisV1::Verified {
                snapshot: Box::new(snap_r2),
            },
            &SubjectSoulGenerationLayerIntentV1 {
                operation_id: format!("op-sm-{}", owner.soul_id),
                authority: SubjectSoulGenerationLayerAuthorityV1::MountedAgentPersona {
                    actor_subject_id: owner.subject_id.clone(),
                },
                mutations: vec![SubjectSoulGenerationLayerMutationV1::Upsert {
                    layer: SubjectSoulGenerationLayerKindV1::SelfModel,
                    expected_previous_digest: None,
                    document: Box::new(sm_doc.clone()),
                }],
            },
            ts + 2,
        )
        .unwrap()
        else {
            panic!("expected SelfModel layer Commit");
        };
        final_head = *post_head;
        final_manifest = *post_manifest;
        extra_layer = Some((sm_ns.into(), sm_key, sm_doc));
    }

    let batch = p
        .storage()
        .with_snapshot(|snap| {
            let mut b = WriteBatch::new(format!("seed-soul-rev-{}", owner.soul_id))
                .with_privilege(WritePrivilege::SoulGovernance);
            b.mutations.push(Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&final_head).unwrap(),
            });
            b.mutations.push(Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&final_manifest).unwrap(),
            });
            b.mutations.push(Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                key: mat1_key.clone(),
                value: serde_json::to_value(&f_mat).unwrap(),
            });
            b.mutations.push(Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                key: mat2_key.clone(),
                value: serde_json::to_value(&r2_mat).unwrap(),
            });
            b.mutations.push(Mutation::PutJson {
                namespace: "self_authored_core".into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&r2_core_doc).unwrap(),
            });
            b.mutations.push(Mutation::PutJson {
                namespace: "core_revision_ledger".into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&r2_ledger_doc).unwrap(),
            });
            if let Some((ns, k, doc)) = &extra_layer {
                b.mutations.push(Mutation::PutJson {
                    namespace: ns.clone(),
                    key: k.clone(),
                    value: serde_json::to_value(doc).unwrap(),
                });
            }
            append_perception_soul_source_closure_in_snapshot(
                snap,
                &mut b.mutations,
                &mut b.preconditions,
            )?;
            Ok(b)
        })
        .unwrap();
    p.storage().commit(batch).unwrap();
    (mat2_key, final_manifest)
}

#[test]
fn visual_turn_archive_restore_mask_then_delete_raw_keeps_perception_graph_clean() {
    use crate::runtime::perception_store::archive_and_verify::PerceptionDomainVerifier;
    use crate::runtime::perception_store::{
        perception_episode_storage_key, PerceptionDeliveryEvidenceV1, PerceptionEpisodeEvidenceV1,
        PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    };
    use crate::storage::backend::DomainMaintenanceHook;
    use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
    use bm_core::memory::{
        AttributionConfidence, CanonicalTurnCommitmentV1, PerceptionModality,
        PerceptionReplyEvidenceV1, PerceptionRetentionCeiling, PerceptionScope,
        PerceptionSourceDependentEdgeV1, PerceptionSourceDependentKindV1,
        PerceptionSourceDependentsRootV1, PerceptionSourceKey, PerceptionSourceKind,
        PerceptionSourceRef, PerceptionTime, SubjectAttribution, TranscriptLifecycleRequest,
        TranscriptLifecycleState, TranscriptLifecycleTransition, TranscriptPerceptionSourceUseV1,
        TranscriptTurnHeader, VisualClassification, VisualEvidenceOrigin, VisualObservation,
        VisualObservationUncertainty, VisualSensitivity,
    };

    let p = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let space = "space-a";
    let subject = "subject:a";
    let p_source = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-lc".into(),
        device_id: Some("cam-lc".into()),
        source_id: "visual-lc".into(),
        source_generation: 1,
    };
    let p_scope = PerceptionScope {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        session_id: "sess-lc".into(),
        turn_id: Some("turn-vis-lc".into()),
        step_id: None,
    };
    let perc = p.perception_store();
    perc.register_source_authorization(
        &p_scope,
        &p_source,
        PerceptionSourceKind::HostVisualObservation,
        0,
        1,
        PerceptionRetentionCeiling::DurableSemantic,
        true,
        p.event_scope().clone(),
        "tx-lc-auth".into(),
        now,
    )
    .unwrap();
    let episode = PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        source: p_source.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: "ep-lc-1".into(),
        input_id: "in-lc".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-lc".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        audio_free_video_sha256: None,
        observation: Some(VisualObservation {
            scope: p_scope,
            source_key: p_source,
            revoke_epoch: 0,
            input_id: "in-lc".into(),
            observed_at_unix_ms: Some(1_000),
            text: "A green teacup on the table.".into(),
            search_terms: vec!["teacup".into(), "table".into()],
            uncertainty: VisualObservationUncertainty::Low,
            evidence_origin: VisualEvidenceOrigin::BeetleInference {
                provider_id: "vision-lc".into(),
                request_receipt_digest: format!("sha256:{}", "d".repeat(64)),
                inference_digest: format!("sha256:{}", "e".repeat(64)),
            },
            classification: VisualClassification {
                subject_attribution: SubjectAttribution::VerifiedCurrentUser,
                attribution_confidence: AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: VisualSensitivity::Ordinary,
                minor_present: false,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["ev-lc".into()],
                conflicting_evidence: false,
            },
        }),
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: "in-lc".into(),
            packet_id: "pkt-lc".into(),
            turn_id: "turn-vis-lc".into(),
            final_request_sha256: format!("sha256:{}", "a".repeat(64)),
            sent_media_sha256: format!("sha256:{}", "b".repeat(64)),
            receipt_sha256: format!("sha256:{}", "c".repeat(64)),
        }),
        media: None,
    };
    let (_, visual_ref) = perc
        .persist_perception_episode(
            episode,
            None,
            p.event_scope().clone(),
            "tx-ep-lc".into(),
            now + 1,
        )
        .unwrap();

    let key = ConversationKey::new(space, "cli", "conv-vis-lc").unwrap();
    let mut intent = sample_turn_intent(
        space,
        subject,
        "cli",
        "conv-vis-lc",
        "turn-vis-lc",
        1,
        "teacup visible",
        now + 2,
    );
    let asst_seq = intent.record.assistant_messages[0].message.sequence;
    intent.record.perception_source_uses = vec![TranscriptPerceptionSourceUseV1 {
        source: visual_ref.clone(),
        first_affected_assistant_sequence: asst_seq,
        delivery: PerceptionReplyEvidenceV1::HostAttested {
            receipt_digest: format!("sha256:{}", "c".repeat(64)),
        },
    }];
    ConversationTranscriptStore::append_turn_intent(&p, &intent).unwrap();

    let turn_key = TranscriptTurnHeader::storage_key_for(&key, subject, "turn-vis-lc");
    let ep_key =
        perception_episode_storage_key(space, subject, &visual_ref.source, &visual_ref.episode_id)
            .unwrap();
    let read_hdr = || -> TranscriptTurnHeader {
        serde_json::from_value(
            p.storage()
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)
                .unwrap()
                .unwrap(),
        )
        .unwrap()
    };
    let active_digest = CanonicalTurnCommitmentV1::from_turn_header(&read_hdr())
        .unwrap()
        .perception_dependent_digest(TranscriptLifecycleState::Active)
        .unwrap();
    let init_root = PerceptionSourceDependentsRootV1::new(
        visual_ref,
        vec![PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::TranscriptTurn,
            memory_space_id: space.into(),
            subject_id: subject.into(),
            relationship_id: None,
            owner_key: turn_key.clone(),
            owner_revision: Some(1),
            content_digest: active_digest,
        }],
    )
    .unwrap();
    p.storage()
        .commit(
            WriteBatch::new("seed-lc-vis-edge").with_mutation(Mutation::PutJson {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: ep_key.clone(),
                value: bm_core::compact_runtime::json::to_value(&init_root).unwrap(),
            }),
        )
        .unwrap();

    // Archive -> Restore -> Mask -> DeleteRaw must keep PerceptionDomainVerifier at 0 findings at EVERY step!
    for (step, (transition, expected_state)) in [
        (
            TranscriptLifecycleTransition::Archive,
            Some(TranscriptLifecycleState::Archived),
        ),
        (
            TranscriptLifecycleTransition::Restore,
            Some(TranscriptLifecycleState::Active),
        ),
        (
            TranscriptLifecycleTransition::Mask,
            Some(TranscriptLifecycleState::Masked),
        ),
        (TranscriptLifecycleTransition::DeleteRaw, None),
    ]
    .into_iter()
    .enumerate()
    {
        let req = TranscriptLifecycleRequest {
            key: key.clone(),
            turn_id: Some("turn-vis-lc".into()),
            transition,
            reason: format!("step-{step}"),
            requested_by: subject.into(),
            requested_at: now + 10 + step as u64,
        };
        ConversationTranscriptStore::apply_lifecycle_request(&p, subject, &req).unwrap();

        let root: PerceptionSourceDependentsRootV1 = serde_json::from_value(
            p.storage()
                .get_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &ep_key)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        let tx_edges: Vec<_> = root
            .edges
            .iter()
            .filter(|e| e.kind == PerceptionSourceDependentKindV1::TranscriptTurn)
            .collect();
        match expected_state {
            Some(state) => {
                let expected_digest = CanonicalTurnCommitmentV1::from_turn_header(&read_hdr())
                    .unwrap()
                    .perception_dependent_digest(state)
                    .unwrap();
                assert_eq!(tx_edges.len(), 1);
                assert_eq!(tx_edges[0].content_digest, expected_digest);
            }
            None => assert!(
                tx_edges.is_empty(),
                "DeleteRaw must remove TranscriptTurn edge"
            ),
        }
        let findings = p
            .storage()
            .with_snapshot(|snap| PerceptionDomainVerifier.verify_domain(snap))
            .unwrap();
        assert!(
            findings.is_empty(),
            "PerceptionDomainVerifier failed after {transition:?}: {findings:?}"
        );
    }
}

#[test]
fn snapshot_closure_rejects_forged_graph_keys_swapped_nodes_and_missing_control_revisions() {
    use crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
    use crate::storage::types::StoreSnapshot;
    use bm_core::memory::{
        build_memory_graph_persistence_plan, memory_graph_backlink_key,
        memory_graph_scope_manifest_key, memory_graph_scope_revision_key, EvidenceBacklink,
        GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
        LongTermMemoryVersionScopeManifest, LongTermMemoryVersionTransitionBinding,
        MemoryGraphNode, MemoryGraphNodeKind, MemoryGraphOwnerBinding, MemoryGraphScopeManifest,
        LONG_TERM_CONTROL_REVISION_NAMESPACE, MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_INDEX_NAMESPACE,
        MEMORY_GRAPH_MANIFEST_NAMESPACE, MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_NODE_NAMESPACE, MEMORY_GRAPH_REVISION_NAMESPACE,
    };

    let p = open_in_memory_platform();
    let base_snap = || StoreSnapshot {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        json: Default::default(),
        blobs: Default::default(),
        events: Vec::new(),
    };

    // 1. Two graph manifests with colliding forged revision.storage_key MUST fail closed.
    let make_graph_plan = |space: &str, subject: &str, id_a: &str, id_b: &str| {
        let owner_a = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id_a);
        let owner_b = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id_b);
        let backlinks = vec![
            EvidenceBacklink {
                source_kind: "note".to_string(),
                source_id: id_a.to_string(),
                fingerprint: format!("fp:{id_a}"),
            },
            EvidenceBacklink {
                source_kind: "note".to_string(),
                source_id: id_b.to_string(),
                fingerprint: format!("fp:{id_b}"),
            },
        ];
        let nodes = vec![
            MemoryGraphNode {
                node_id: format!("node:{id_a}"),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: format!("label-{id_a}"),
                evidence_refs: vec![id_a.to_string()],
            },
            MemoryGraphNode {
                node_id: format!("node:{id_b}"),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: format!("label-{id_b}"),
                evidence_refs: vec![id_b.to_string()],
            },
        ];
        let bindings = vec![
            MemoryGraphOwnerBinding {
                node_id: nodes[0].node_id.clone(),
                owner_ref: owner_a,
                owner_revision: 1,
                visible: true,
            },
            MemoryGraphOwnerBinding {
                node_id: nodes[1].node_id.clone(),
                owner_ref: owner_b,
                owner_revision: 1,
                visible: true,
            },
        ];
        let plan = build_memory_graph_persistence_plan(
            space,
            subject,
            1,
            nodes.clone(),
            Vec::new(),
            backlinks.clone(),
            bindings,
        );
        (plan, nodes, backlinks)
    };
    let (plan_a, nodes_a, backlinks_a) =
        make_graph_plan("space:g1", "subject:a", "ltm-a1", "ltm-a2");
    assert!(plan_a.accepted, "{:?}", plan_a.failures);
    let mut snap = base_snap();
    let manifest_a = plan_a.scope_manifest.clone().unwrap();
    let rev_a = plan_a.revision.clone().unwrap();
    let mut forged_manifest_b: MemoryGraphScopeManifest =
        make_graph_plan("space:g2", "subject:b", "ltm-b1", "ltm-b2")
            .0
            .scope_manifest
            .unwrap();
    forged_manifest_b.revision.storage_key =
        memory_graph_scope_revision_key("space:g1", "subject:a");
    snap.json
        .entry(MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(
            memory_graph_scope_manifest_key("space:g1", "subject:a"),
            serde_json::to_value(&manifest_a).unwrap(),
        );
    snap.json
        .entry(MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(
            memory_graph_scope_manifest_key("space:g2", "subject:b"),
            serde_json::to_value(&forged_manifest_b).unwrap(),
        );
    snap.json
        .entry(MEMORY_GRAPH_REVISION_NAMESPACE.to_string())
        .or_default()
        .insert(
            rev_a.revision_key.clone(),
            serde_json::to_value(&rev_a).unwrap(),
        );
    let err = p
        .import_store_snapshot(&snap)
        .expect_err("forged colliding revision.storage_key must fail closed");
    assert!(err.to_string().contains("revision"), "err={err}");

    // 2. Swapped graph nodes across two valid document_keys & duplicated recall index under sibling key.
    let mut valid_snap = base_snap();
    valid_snap
        .json
        .entry(MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(
            memory_graph_scope_manifest_key("space:g1", "subject:a"),
            serde_json::to_value(&manifest_a).unwrap(),
        );
    valid_snap
        .json
        .entry(MEMORY_GRAPH_REVISION_NAMESPACE.to_string())
        .or_default()
        .insert(
            rev_a.revision_key.clone(),
            serde_json::to_value(&rev_a).unwrap(),
        );
    for idx in &plan_a.recall_indexes {
        valid_snap
            .json
            .entry(MEMORY_GRAPH_INDEX_NAMESPACE.to_string())
            .or_default()
            .insert(idx.index_key.clone(), serde_json::to_value(idx).unwrap());
    }
    for mem in &plan_a.node_memberships {
        valid_snap
            .json
            .entry(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string())
            .or_default()
            .insert(
                mem.membership_key.clone(),
                serde_json::to_value(mem).unwrap(),
            );
    }
    for mem in &plan_a.node_memberships {
        let node = nodes_a.iter().find(|n| n.node_id == mem.node_id).unwrap();
        valid_snap
            .json
            .entry(MEMORY_GRAPH_NODE_NAMESPACE.to_string())
            .or_default()
            .insert(
                mem.document_key.clone(),
                serde_json::to_value(node).unwrap(),
            );
    }
    for mem in &plan_a.backlink_memberships {
        valid_snap
            .json
            .entry(MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string())
            .or_default()
            .insert(
                mem.membership_key.clone(),
                serde_json::to_value(mem).unwrap(),
            );
        let bl = backlinks_a
            .iter()
            .find(|b| memory_graph_backlink_key(&b.source_kind, &b.source_id) == mem.backlink_key)
            .unwrap();
        valid_snap
            .json
            .entry(MEMORY_GRAPH_BACKLINK_NAMESPACE.to_string())
            .or_default()
            .insert(mem.document_key.clone(), serde_json::to_value(bl).unwrap());
    }
    p.import_store_snapshot(&valid_snap)
        .expect("baseline graph snapshot must import cleanly");

    let mut swapped_nodes = valid_snap.clone();
    let k0 = plan_a.node_memberships[0].document_key.clone();
    let k1 = plan_a.node_memberships[1].document_key.clone();
    let n0 = swapped_nodes.json[MEMORY_GRAPH_NODE_NAMESPACE][&k0].clone();
    let n1 = swapped_nodes.json[MEMORY_GRAPH_NODE_NAMESPACE][&k1].clone();
    swapped_nodes
        .json
        .get_mut(MEMORY_GRAPH_NODE_NAMESPACE)
        .unwrap()
        .insert(k0, n1);
    swapped_nodes
        .json
        .get_mut(MEMORY_GRAPH_NODE_NAMESPACE)
        .unwrap()
        .insert(k1, n0);
    let swap_err = p
        .import_store_snapshot(&swapped_nodes)
        .expect_err("swapped graph node documents across valid keys must fail closed");
    assert!(swap_err.to_string().contains("node document key mismatch"));

    let mut dup_idx = valid_snap.clone();
    let idx_k0 = plan_a.recall_indexes[0].index_key.clone();
    let idx_k1 = plan_a.recall_indexes[1].index_key.clone();
    let idx_v0 = dup_idx.json[MEMORY_GRAPH_INDEX_NAMESPACE][&idx_k0].clone();
    dup_idx
        .json
        .get_mut(MEMORY_GRAPH_INDEX_NAMESPACE)
        .unwrap()
        .insert(idx_k1, idx_v0);
    let idx_err = p
        .import_store_snapshot(&dup_idx)
        .expect_err("duplicated recall index under sibling key must fail closed");
    assert!(idx_err.to_string().contains("recall index key mismatch"));

    // 3. LongTermVersionScopeManifest transition_binding referencing missing control revision fails closed.
    let mut lt_snap = base_snap();
    let tb = LongTermMemoryVersionTransitionBinding::new(
        GovernedOwnerRevisionRef {
            owner_ref: GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "ltm-ctrl"),
            owner_revision: 1,
        },
        "space:g1/missing-ctrl",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    )
    .unwrap();
    let lt_manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
        "space:g1",
        "space:g1",
        1,
        Vec::new(),
        vec![tb],
    )
    .unwrap();
    lt_snap
        .json
        .entry(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(
            lt_manifest.physical_key.clone(),
            serde_json::to_value(&lt_manifest).unwrap(),
        );
    lt_snap
        .json
        .entry(LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string())
        .or_default();
    let ctrl_err = p
        .import_store_snapshot(&lt_snap)
        .expect_err("missing transition control revision must fail closed");
    assert!(ctrl_err.to_string().contains("control revision missing"));
}

#[test]
fn snapshot_closure_rejects_cross_space_mismatched_and_stripped_long_term_transitions() {
    use crate::runtime::recall_store::{
        LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
    };
    use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
    use crate::storage::types::StoreSnapshot;
    use bm_core::memory::{
        long_term_version_head_key, long_term_version_material_key,
        long_term_version_scope_manifest_key, plan_long_term_memory_upsert,
        scoped_long_term_control_storage_key, GovernedOwnerRevisionRef, LongTermControlOperation,
        LongTermMemoryControlRevision, LongTermMemoryControlRevisionIntent, LongTermMemoryDraft,
        LongTermMemoryEntryPlan, LongTermMemoryHeadManifest, LongTermMemoryKind,
        LongTermMemoryProvenance, LongTermMemoryRetainedRevisionDigest,
        LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
        LongTermMemoryVersionScopeManifest, LongTermMemoryVersionTransitionBinding,
        MemoryEvidenceAuthority, MemoryPrivacyClass, MemorySubjectVisibilityPolicy,
        LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
    };

    let p = open_in_memory_platform();
    let space = "space:lt-closure";
    let ts = 1_700_000_000u64;
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "tea preference".into(),
        content: "prefers green tea".into(),
        keywords: vec!["tea".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat-1".into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec!["synthetic:tea".into()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(ts),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    };
    let entry1 = match plan_long_term_memory_upsert(None, &draft, ts, None) {
        LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("expected created entry, got {other:?}"),
    };
    let mut entry2 = entry1.clone();
    entry2.content = "prefers oolong tea".into();
    entry2.owner_revision = 2;
    entry2.source_revision = Some(2);
    entry2.updated_at = ts + 10;

    let mat1 = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry1,
        ts,
        None,
        Vec::new(),
    )
    .unwrap();
    let mat2 = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry2,
        ts + 10,
        Some(mat1.owner_revision_ref()),
        Vec::new(),
    )
    .unwrap();
    let intent = LongTermMemoryControlRevisionIntent::for_owner_change(
        "rev-lt-1-2",
        LongTermControlOperation::Correct,
        &entry1,
        Some(&entry2),
        "user correction",
        space.into(),
        None,
        space,
        ts + 10,
        Vec::new(),
    )
    .unwrap();
    let ctrl = LongTermMemoryControlRevision::bind(intent, &mat1, Some(&mat2)).unwrap();
    let ctrl_key = scoped_long_term_control_storage_key(
        space,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &ctrl.revision_id,
    )
    .unwrap();
    let tb = LongTermMemoryVersionTransitionBinding::new(
        ctrl.transition.predecessor.clone(),
        ctrl_key.clone(),
        ctrl.content_digest.clone(),
    )
    .unwrap();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: mat1.owner_ref.clone(),
        current_revision: 2,
        retained_revision_digests: vec![
            LongTermMemoryRetainedRevisionDigest {
                owner_revision: 1,
                content_digest: mat1.content_digest.clone(),
            },
            LongTermMemoryRetainedRevisionDigest {
                owner_revision: 2,
                content_digest: mat2.content_digest.clone(),
            },
        ],
        terminal_transition_ref: None,
        manifest_revision: 2,
    };
    let head_key = long_term_version_head_key(space, space, &head.owner_ref).unwrap();
    let mat1_key = long_term_version_material_key(space, space, &head.owner_ref, 1).unwrap();
    let mat2_key = long_term_version_material_key(space, space, &head.owner_ref, 2).unwrap();
    let manifest = LongTermMemoryVersionScopeManifest::build(
        space,
        space,
        2,
        &[head.clone()],
        &[mat1.clone(), mat2.clone()],
        &[ctrl.transition.clone()],
        &[tb.clone()],
        8,
    )
    .unwrap();
    let scope_key = long_term_version_scope_manifest_key(space, space).unwrap();

    let mut valid_snap = StoreSnapshot {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        json: Default::default(),
        blobs: Default::default(),
        events: Vec::new(),
    };
    valid_snap
        .json
        .entry(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(scope_key.clone(), serde_json::to_value(&manifest).unwrap());
    valid_snap
        .json
        .entry(LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(head_key, serde_json::to_value(&head).unwrap());
    let mats_map = valid_snap
        .json
        .entry(LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string())
        .or_default();
    mats_map.insert(mat1_key, serde_json::to_value(&mat1).unwrap());
    mats_map.insert(mat2_key, serde_json::to_value(&mat2).unwrap());
    valid_snap
        .json
        .entry(LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string())
        .or_default()
        .insert(ctrl_key.clone(), serde_json::to_value(&ctrl).unwrap());
    p.import_store_snapshot(&valid_snap)
        .expect("valid 2-revision long-term snapshot with bound control revision must import");

    let head_binding = LongTermMemoryVersionHeadBinding::from_head(&head).unwrap();
    let with_tampered_ctrl = |bad_ctrl: LongTermMemoryControlRevision| {
        let mut snap = valid_snap.clone();
        let bad_tb = LongTermMemoryVersionTransitionBinding::new(
            tb.predecessor.clone(),
            ctrl_key.clone(),
            bad_ctrl.content_digest.clone(),
        )
        .unwrap();
        let bad_manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
            space,
            space,
            2,
            vec![head_binding.clone()],
            vec![bad_tb],
        )
        .unwrap();
        snap.json
            .get_mut(LONG_TERM_CONTROL_REVISION_NAMESPACE)
            .unwrap()
            .insert(ctrl_key.clone(), serde_json::to_value(&bad_ctrl).unwrap());
        snap.json
            .get_mut(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE)
            .unwrap()
            .insert(
                scope_key.clone(),
                serde_json::to_value(&bad_manifest).unwrap(),
            );
        snap
    };

    // 1. Cross-space control revision must fail closed.
    let mut cross_space_ctrl = ctrl.clone();
    cross_space_ctrl.memory_space_id = "space:other".into();
    cross_space_ctrl.factual_owner_id = "space:other".into();
    cross_space_ctrl.content_digest = cross_space_ctrl.canonical_content_digest().unwrap();
    let err = p
        .import_store_snapshot(&with_tampered_ctrl(cross_space_ctrl))
        .expect_err("cross-space control revision must fail closed");
    assert!(err.to_string().contains("control revision drift"), "{err}");

    // 2. Mismatched ctrl.transition.predecessor must fail closed.
    let mut bad_pred_ctrl = ctrl.clone();
    bad_pred_ctrl.transition.predecessor =
        GovernedOwnerRevisionRef::try_new(head.owner_ref.clone(), 99).unwrap();
    bad_pred_ctrl.transition.successor =
        Some(GovernedOwnerRevisionRef::try_new(head.owner_ref.clone(), 100).unwrap());
    bad_pred_ctrl.content_digest = bad_pred_ctrl.canonical_content_digest().unwrap();
    let err = p
        .import_store_snapshot(&with_tampered_ctrl(bad_pred_ctrl))
        .expect_err("mismatched transition predecessor must fail closed");
    assert!(err.to_string().contains("control revision drift"), "{err}");

    // 3. Tampered predecessor_material_digest must fail closed.
    let mut bad_digest_ctrl = ctrl.clone();
    bad_digest_ctrl.predecessor_material_digest = "b".repeat(64);
    bad_digest_ctrl.content_digest = bad_digest_ctrl.canonical_content_digest().unwrap();
    let err = p
        .import_store_snapshot(&with_tampered_ctrl(bad_digest_ctrl))
        .expect_err("tampered predecessor_material_digest must fail closed");
    assert!(err.to_string().contains("control revision drift"), "{err}");

    // 4. Stripped transition_bindings on a 2-revision owner must fail closed even with valid closure_digest.
    let mut stripped_snap = valid_snap.clone();
    let stripped_manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
        space,
        space,
        2,
        vec![head_binding],
        Vec::new(),
    )
    .unwrap();
    stripped_snap
        .json
        .get_mut(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE)
        .unwrap()
        .insert(scope_key, serde_json::to_value(&stripped_manifest).unwrap());
    let err = p
        .import_store_snapshot(&stripped_snap)
        .expect_err("stripped required transition_bindings must fail closed");
    assert!(
        err.to_string().contains("closure validation failed"),
        "{err}"
    );
}

#[test]
fn s4c2a_red_team_regressions_blob_keys_soul_orphans_and_sqlite_lease() {
    use crate::runtime::scoped_adapters::maintenance_hook::canonical_sqlite_key;
    use crate::runtime::transcript_store::maintenance::TranscriptDomainMaintenanceHook;
    use crate::storage::backend::DomainMaintenanceHook;
    use bm_core::memory::{
        SubjectSoulLifecycleErrorKey, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1,
        SubjectSoulReadViewV1, TranscriptLifecycleRequest, TranscriptLifecycleTransition,
    };

    // 1. Forbidden legacy unscoped `skills` blob key blocked on BOTH `SkillStorage::write` & `import_store_snapshot`.
    let p = open_in_memory_platform();
    let write_err = p
        .skill_storage()
        .write("agent_tool_experience__legacy", b"{}")
        .expect_err("SkillStorage::write must reject legacy agent_tool_experience blob key");
    assert!(write_err.to_string().contains("forbidden"), "{write_err}");

    let mut bad_blob_snap = p.export_store_snapshot().unwrap();
    bad_blob_snap
        .blobs
        .entry("skills".to_string())
        .or_default()
        .insert("agent_tool_experience__legacy".to_string(), b"{}".to_vec());
    let snap_err = p
        .import_store_snapshot(&bad_blob_snap)
        .expect_err("import_store_snapshot must reject legacy agent_tool_experience blob key");
    assert!(snap_err.to_string().contains("forbidden"), "{snap_err}");

    // 2. Orphan doc in one of the 6 newly covered SubjectGlobalSoul namespaces (`private_garden`)
    //    must fail closed on BOTH read_verified_subject_soul AND SdkDomainMaintenanceHook::verify_domain.
    p.tamper_json_document_for_nonproduction_harness(
        "private_garden",
        "space:pg/subject:u1/soul:soul:u1/orphan",
        json!({
            "memory_space_id": "space:pg",
            "subject_id": "u1",
            "soul_id": "soul:u1",
            "body": "orphan private garden doc"
        }),
    )
    .unwrap();
    let budget = p.current_runtime_budget(current_unix_secs().max(1));
    let soul_err = p
        .soul_store()
        .read_verified_subject_soul(
            "space:pg",
            "soul:u1",
            &SubjectSoulReadRequestV1 {
                target_subject_id: "u1".into(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            &budget,
        )
        .expect_err("orphan private_garden doc must fail closed");
    assert_eq!(
        soul_err.lifecycle_error_key(),
        SubjectSoulLifecycleErrorKey::RepairRequired
    );
    let findings = p
        .storage()
        .with_snapshot(|snap| p.domain_maintenance_hook().verify_domain(snap))
        .unwrap();
    assert!(
        findings.iter().any(|f| {
            f.stage == "orphan_subject_soul_layer_document"
                && f.namespace.as_deref() == Some("private_garden")
        }),
        "{findings:?}"
    );

    // 3. `canonical_sqlite_key` matches before vs after creating nested directories,
    //    and `verify_sqlite_offline` serializes against `acquire_sqlite_maintenance_guard`.
    let base = std::env::temp_dir().join(format!(
        "bm-s4c2a-lease-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let nested_db = base.join("a").join("b").join("memory.sqlite3");
    let before_create = canonical_sqlite_key(&nested_db);
    std::fs::create_dir_all(nested_db.parent().unwrap()).unwrap();
    std::fs::write(&nested_db, b"").unwrap();
    let after_create = canonical_sqlite_key(&nested_db);
    assert_eq!(before_create, after_create);
    #[cfg(feature = "sqlite-store")]
    {
        use crate::runtime::scoped_adapters::maintenance_hook::acquire_sqlite_maintenance_guard;

        let cfg = StoreBackendConfig::sqlite(
            &nested_db,
            bm_core::feature_gate::ProfileId::ServerLinuxDevFull,
        )
        .unwrap()
        .with_lock_timeout(std::time::Duration::ZERO);
        let _maint = acquire_sqlite_maintenance_guard(&cfg).unwrap();
        let verify_err = ScopedStoragePlatform::verify_sqlite_offline(&cfg)
            .expect_err("verify_sqlite_offline must yield sqlite_maintenance_busy under maint");
        assert!(
            verify_err.to_string().contains("sqlite_maintenance_busy"),
            "{verify_err}"
        );
    }
    let _ = std::fs::remove_dir_all(&base);

    // 4. TranscriptDomainMaintenanceHook flags BOTH non-array corrupted `session` under RawDeleted
    //    AND dangling `ConversationTranscriptAuxManifest` entries whose target attr was deleted.
    let tp = open_in_memory_platform();
    let now = current_unix_secs().max(1_700_000_000);
    let key = ConversationKey::new("space-tx", "cli", "conv-rt").unwrap();
    let intent = sample_turn_intent(
        "space-tx",
        "subject:a",
        "cli",
        "conv-rt",
        "t1",
        1,
        "hi",
        now,
    );
    ConversationTranscriptStore::append_turn_intent(&tp, &intent).unwrap();
    let attr = TranscriptAttrEnvelope {
        attr_id: "attr-rt".into(),
        target: TranscriptAttrTarget {
            key: key.clone(),
            scope: TranscriptAttrScope::Turn,
            turn_id: "t1".into(),
            message_id: None,
        },
        key: "host.ui.pin".into(),
        value_kind: TranscriptAttrValueKind::JsonObject,
        schema_ref: None,
        value: json!({"pinned": true}),
        visibility: HostRefVisibility::HostUi,
        source: TranscriptAttrSource {
            writer: "subject:a".into(),
            source_kind: TranscriptAttrSourceKind::HostReported,
            written_at: now + 1,
            audit_reason: "pin".into(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 1024,
            redaction_policy: TranscriptAttrRedactionPolicy::FollowTranscript,
            export_allowed: false,
        },
        links: Vec::new(),
        created_at: now + 1,
        updated_at: now + 1,
    };
    ConversationTranscriptStore::upsert_transcript_attrs(&tp, &key, "subject:a", &[attr]).unwrap();
    let attr_keys = tp
        .read_json_namespace_unchecked_for_nonproduction_harness("conversation_transcript_attr")
        .unwrap();
    assert_eq!(attr_keys.len(), 1);
    tp.delete_json_document_for_nonproduction_harness(
        "conversation_transcript_attr",
        &attr_keys[0].0,
    )
    .unwrap();
    let aux_findings = tp
        .storage()
        .with_snapshot(|snap| TranscriptDomainMaintenanceHook.verify_domain(snap))
        .unwrap();
    assert!(
        aux_findings.iter().any(|f| {
            f.stage == "conversation_transcript_query_closure"
                && f.namespace.as_deref() == Some("conversation_transcript_aux_manifests")
        }),
        "{aux_findings:?}"
    );
    ConversationTranscriptStore::apply_lifecycle_request(
        &tp,
        "subject:a",
        &TranscriptLifecycleRequest {
            key,
            turn_id: Some("t1".into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "erase".into(),
            requested_by: "subject:a".into(),
            requested_at: now + 2,
        },
    )
    .unwrap();
    let mut overlay = super::overlay_snapshot::OverlayState::default();
    overlay.json.insert(
        ("session".to_string(), intent.record.session_chat_id.clone()),
        Some(json!({"corrupt": 1})),
    );
    let sess_findings = tp
        .storage()
        .with_snapshot(|snap| {
            let view = super::overlay_snapshot::OverlaySnapshot {
                base: snap,
                base_generation: snap.generation()?,
                overlay: overlay.clone(),
            };
            TranscriptDomainMaintenanceHook.verify_domain(&view)
        })
        .unwrap();
    assert!(
        sess_findings.iter().any(|f| {
            f.stage == "erased_transcript_session_retained"
                && f.namespace.as_deref() == Some("session")
        }),
        "{sess_findings:?}"
    );
}
