use super::super::*;
use crate::store_internal::recall_index::RecallIndexAddress;
use bm_core::memory::{
    plan_continuity_capsules, ContinuityCapsule, ContinuityCapsuleDraft, ContinuityCapsuleKind,
    ContinuityCapsuleScopeKind, ContinuityCapsuleStatus, ContinuityCapsuleStore,
    MAX_CONTINUITY_CAPSULES, MAX_CONTINUITY_CAPSULES_PER_SCOPE,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct SqliteFixture(PathBuf);

impl SqliteFixture {
    fn new() -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "bm-capsule-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).expect("isolated SQLite directory");
        Self(dir)
    }

    fn open(&self) -> (MemoryStoreHandle, MemoryRuntime) {
        self.open_for("owner-default", "agent:capsule-agent")
    }

    fn handle(&self) -> MemoryStoreHandle {
        let config =
            crate::StoreBackendConfig::sqlite(self.0.join("store.sqlite3"), test_host_profile())
                .expect("SQLite config");
        MemoryStoreHandle::open(config).expect("open SQLite")
    }

    fn register_space(&self, owner: &str, primary: &str, siblings: &[&str]) {
        let mut registry = bm_core::memory::SubjectRegistry::single_agent_default_with_subject(
            owner,
            "capsule-agent",
            None,
            primary,
        )
        .unwrap();
        let handle = self.handle();
        let initial = handle
            .initialize_subject_registry(registry.clone())
            .unwrap();
        if siblings.is_empty() {
            return;
        }
        for &subject in siblings {
            registry
                .upsert_subject(bm_core::memory::SubjectDescriptor::agent_persona(
                    subject, subject,
                ))
                .unwrap();
        }
        handle
            .compare_exchange_subject_registry(&initial, registry)
            .unwrap();
    }

    fn open_for(&self, owner: &str, subject: &str) -> (MemoryStoreHandle, MemoryRuntime) {
        let store = self.handle();
        let runtime = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("capsule-agent", owner).expect("identity"))
            .subject_id(subject)
            .scope(MemoryScope::new("local", "chat-a").expect("scope"))
            .store(store)
            .build()
            .expect("runtime");
        let mounted = runtime
            .config
            .store_platform
            .clone()
            .expect("mounted Store");
        (MemoryStoreHandle::from_platform(mounted), runtime)
    }
}

impl Drop for SqliteFixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).expect("clean up SQLite fixture");
    }
}

#[derive(Clone, Copy)]
enum WritePath {
    Direct,
    PostTurn,
}

fn draft(run_id: &str, topic: &str) -> ContinuityCapsuleDraft {
    ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::WorkSession,
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: "chat-a".into(),
        source_channel: "local".into(),
        source_chat_id: "chat-a".into(),
        run_id: run_id.into(),
        topic: topic.into(),
        summary: format!("Collect evidence for {run_id}"),
        ..Default::default()
    }
}

fn commit(runtime: &MemoryRuntime, plan: MemoryStoreMutationPlan) -> Result<()> {
    let lifecycle = runtime.start_lifecycle(
        RuntimeLifecycleOperation::Maintain,
        RuntimeLifecycleTrigger::SdkCall,
        RuntimeLifecycleModeInput::default(),
    );
    runtime.commit_memory_write_transaction(MemoryWriteTransactionCommit {
        lifecycle,
        operation: "test.continuity_capsule",
        lifecycle_kind: RuntimeLifecycleEventKind::OperatorAction,
        lifecycle_effect: RuntimeLifecycleEffect::RecordOperatorAction,
        changed: !plan.mutations.is_empty(),
        summary: "Persist a continuity capsule".into(),
        extra_payload: &[],
        changed_count: plan.mutations.len(),
        plan,
    })?;
    Ok(())
}

fn capsule_effect(
    current: &[ContinuityCapsule],
    drafts: &[ContinuityCapsuleDraft],
    now_secs: u64,
) -> (SelfRuntimePlannedEffectV1, Vec<ContinuityCapsule>) {
    let (changes, _) = plan_continuity_capsules(current, drafts, now_secs).expect("Core plan");
    let mut expected = current.to_vec();
    changes.apply_to(&mut expected).expect("Core post-image");
    (
        SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { changes },
        expected,
    )
}

fn all(store: &MemoryStoreHandle) -> Vec<ContinuityCapsule> {
    ContinuityCapsuleStore::list(store.platform(), MAX_CONTINUITY_CAPSULES)
        .expect("mounted capsules")
}

fn assert_same_capsules(mut actual: Vec<ContinuityCapsule>, mut expected: Vec<ContinuityCapsule>) {
    actual.sort_by(|a, b| a.capsule_id.cmp(&b.capsule_id));
    expected.sort_by(|a, b| a.capsule_id.cmp(&b.capsule_id));
    assert_eq!(
        actual, expected,
        "persisted capsule contents must match the Core post-image"
    );
}

fn write(
    path: WritePath,
    store: &MemoryStoreHandle,
    runtime: &MemoryRuntime,
    draft: ContinuityCapsuleDraft,
    now_secs: u64,
) {
    write_batch(path, store, runtime, &[draft], now_secs);
}

fn write_batch(
    path: WritePath,
    store: &MemoryStoreHandle,
    runtime: &MemoryRuntime,
    drafts: &[ContinuityCapsuleDraft],
    now_secs: u64,
) {
    let (effect, expected) = capsule_effect(&all(store), drafts, now_secs);
    match path {
        WritePath::Direct => {
            ContinuityCapsuleStore::upsert_many(store.platform(), drafts, now_secs)
                .expect("direct capsule upsert");
        }
        WritePath::PostTurn => {
            let plan = runtime
                .plan_self_runtime_non_soul_effects(&[effect], now_secs)
                .expect("post-turn Store plan");
            commit(runtime, plan).expect("commit post-turn plan");
        }
    }
    assert_same_capsules(all(store), expected);
}

fn assert_scope_indexes_match_owners(store: &MemoryStoreHandle) {
    let snapshot = store.export_replay_snapshot().expect("SQLite snapshot");
    let owners = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == "continuity_capsule")
        .map(|doc| (&doc.key, doc))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut indexed = BTreeSet::new();
    for doc in snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == ContinuityCapsuleScopeIndex::NAMESPACE)
    {
        let index =
            decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(&doc.key, doc.value.clone())
                .expect("valid persisted scope index");
        for address in index.entries {
            let owner = owners.get(&address.key).expect("indexed owner is present");
            let capsule: ContinuityCapsule =
                serde_json::from_value(owner.value.clone()).expect("capsule owner");
            assert_eq!(
                owner.value["memory_space_id"].as_str(),
                Some(index.memory_space_id.as_str())
            );
            assert_eq!(
                owner.value["mounted_subject_id"].as_str(),
                Some(index.mounted_subject_id.as_str())
            );
            assert_eq!(capsule.scope_kind.label(), index.scope_kind);
            assert_eq!(capsule.scope_id, index.scope_id);
            let expected = RecallIndexAddress::json(
                "continuity_capsule",
                &owner.key,
                address.revision,
                capsule.updated_at,
                &owner.value,
            )
            .expect("owner's content address");
            assert_eq!(address, expected);
            assert!(
                indexed.insert(owner.key.clone()),
                "duplicate owner in scope indexes"
            );
        }
    }
    assert_eq!(
        indexed.len(),
        owners.len(),
        "each capsule must be reachable through one scope index"
    );
}

fn load(store: &MemoryStoreHandle) -> Vec<ContinuityCapsule> {
    let mut records = ContinuityCapsuleStore::list_for_scope(
        store.platform(),
        ContinuityCapsuleScopeKind::Chat,
        "chat-a",
        8,
    )
    .expect("read capsule scope");
    records.sort_by(|left, right| left.run_id.cmp(&right.run_id));
    records
}

fn distinct_runs_survive_reopen(path: WritePath) {
    let fixture = SqliteFixture::new();
    let (store, runtime) = fixture.open();
    write(path, &store, &runtime, draft("run-a", "release check"), 10);
    write(path, &store, &runtime, draft("run-b", "release check"), 11);
    drop((store, runtime));
    let (reopened, runtime) = fixture.open();
    let records = load(&reopened);
    assert_eq!(
        records
            .iter()
            .map(|r| r.run_id.as_str())
            .collect::<Vec<_>>(),
        ["run-a", "run-b"]
    );
    assert_ne!(records[0].capsule_id, records[1].capsule_id);
    assert_scope_indexes_match_owners(&reopened);
    let recalled = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            query: "release check".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("public recall on reopened store");
    let runs = recalled
        .working
        .continuity_capsules
        .iter()
        .map(|row| row.run_id.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(runs, BTreeSet::from(["run-a", "run-b"]));
}

fn renamed_and_completed_run_keeps_identity(path: WritePath) {
    let fixture = SqliteFixture::new();
    let (store, runtime) = fixture.open();
    write(path, &store, &runtime, draft("run-a", "release check"), 10);
    let original = load(&store).pop().expect("initial capsule");
    let mut completed = draft("run-a", "verified release");
    completed.kind = ContinuityCapsuleKind::TaskResolution;
    completed.status = ContinuityCapsuleStatus::Done;
    completed.outcome = "Build verified".into();
    write(path, &store, &runtime, completed.clone(), 12);
    write(path, &store, &runtime, completed, 12);
    drop((store, runtime));
    let (reopened, _) = fixture.open();
    let records = load(&reopened);
    assert_eq!(
        records.len(),
        1,
        "one logical run must own just one capsule"
    );
    let record = &records[0];
    assert_eq!(record.capsule_id, original.capsule_id);
    assert_eq!(record.topic, "verified release");
    assert_eq!(record.outcome, "Build verified");
    assert_eq!(record.status, ContinuityCapsuleStatus::Done);
    assert_eq!(
        ContinuityCapsuleStore::get(reopened.platform(), &original.capsule_id)
            .unwrap()
            .as_ref(),
        Some(record)
    );
    assert_scope_indexes_match_owners(&reopened);
}

#[path = "continuity_capsule/erasure.rs"]
mod erasure;

#[test]
fn direct_preserves_distinct_runs_on_reopen() {
    distinct_runs_survive_reopen(WritePath::Direct);
}

#[test]
fn post_turn_preserves_distinct_runs_on_reopen() {
    distinct_runs_survive_reopen(WritePath::PostTurn);
}

#[test]
fn direct_keeps_identity_after_rename_and_completion() {
    renamed_and_completed_run_keeps_identity(WritePath::Direct);
}

#[test]
fn post_turn_keeps_identity_after_rename_and_completion() {
    renamed_and_completed_run_keeps_identity(WritePath::PostTurn);
}

#[test]
fn ordered_post_turn_effects_persist_the_final_core_view_and_supersession() {
    let fixture = SqliteFixture::new();
    let (store, runtime) = fixture.open();
    let (initial, first_view) = capsule_effect(&[], &[draft("", "release check")], 10);
    let superseded_id = first_view[0].capsule_id.clone();
    let (attached, second_view) =
        capsule_effect(&first_view, &[draft("run-a", "release check")], 10);
    let (renamed, expected) =
        capsule_effect(&second_view, &[draft("run-a", "verified release")], 10);
    let physical = runtime
        .plan_self_runtime_non_soul_effects(&[initial, attached, renamed], 10)
        .expect("translate consecutive Core effects into a single transaction");
    assert!(all(&store).is_empty(), "planning must keep writes private");
    commit(&runtime, physical).expect("publish the combined post-turn transaction");
    drop((store, runtime));
    let (reopened, _) = fixture.open();
    assert_same_capsules(all(&reopened), expected);
    let superseded = ContinuityCapsuleStore::get(reopened.platform(), &superseded_id)
        .unwrap()
        .expect("superseded capsule");
    assert_eq!(superseded.status, ContinuityCapsuleStatus::Superseded);
    let active = load(&reopened)
        .into_iter()
        .find(|c| c.run_id == "run-a")
        .expect("active run");
    assert_eq!(active.supersedes, [superseded_id]);
    assert_eq!(active.topic, "verified release");
    assert_scope_indexes_match_owners(&reopened);
}

#[test]
fn mixed_writes_evict_only_the_oldest_capsule_in_the_full_scope() {
    for (seed, last) in [
        (WritePath::Direct, WritePath::PostTurn),
        (WritePath::PostTurn, WritePath::Direct),
    ] {
        let fixture = SqliteFixture::new();
        let (store, runtime) = fixture.open();
        write(seed, &store, &runtime, draft("oldest", "oldest work"), 10);
        let evicted_id = all(&store).pop().unwrap().capsule_id;
        let mut other = draft("other-chat", "work in another chat");
        other.scope_id = "chat-b".into();
        other.source_chat_id = "chat-b".into();
        write(seed, &store, &runtime, other, 11);
        let fill = (1..MAX_CONTINUITY_CAPSULES_PER_SCOPE)
            .map(|n| draft(&format!("run-{n}"), &format!("work {n}")))
            .collect::<Vec<_>>();
        write_batch(seed, &store, &runtime, &fill, 12);
        write(last, &store, &runtime, draft("newest", "newest work"), 13);
        drop((store, runtime));
        let (reopened, _) = fixture.open();
        let records = all(&reopened);
        assert_eq!(records.len(), MAX_CONTINUITY_CAPSULES_PER_SCOPE + 1);
        assert_eq!(
            records.iter().filter(|r| r.scope_id == "chat-a").count(),
            MAX_CONTINUITY_CAPSULES_PER_SCOPE
        );
        assert!(records
            .iter()
            .any(|r| r.run_id == "other-chat" && r.scope_id == "chat-b"));
        assert!(records.iter().any(|r| r.run_id == "newest"));
        assert!(
            ContinuityCapsuleStore::get(reopened.platform(), &evicted_id)
                .unwrap()
                .is_none()
        );
        assert_scope_indexes_match_owners(&reopened);
    }
}

#[test]
fn identical_logical_capsules_are_isolated_by_memory_space_and_subject() {
    let fixture = SqliteFixture::new();
    fixture.register_space("owner-default", "subject-a", &["subject-b"]);
    fixture.register_space("another-owner", "subject-a", &[]);
    let mounts = [
        (
            "owner-default",
            "subject-a",
            "First subject",
            WritePath::Direct,
        ),
        (
            "owner-default",
            "subject-b",
            "Second subject",
            WritePath::PostTurn,
        ),
        (
            "another-owner",
            "subject-a",
            "Other space",
            WritePath::PostTurn,
        ),
    ];
    for (owner, subject, summary, path) in mounts {
        let (store, runtime) = fixture.open_for(owner, subject);
        let mut work = draft("run-a", "release check");
        work.summary = summary.into();
        write(path, &store, &runtime, work, 12);
    }
    let mut ids = BTreeSet::new();
    for (owner, subject, summary, _) in mounts {
        let (store, _) = fixture.open_for(owner, subject);
        let records = load(&store);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.summary, summary);
        assert_eq!(
            ContinuityCapsuleStore::get(store.platform(), &record.capsule_id)
                .unwrap()
                .as_ref(),
            Some(record)
        );
        assert_scope_indexes_match_owners(&store);
        ids.insert(record.capsule_id.clone());
    }
    assert_eq!(
        ids.len(),
        1,
        "physical mount must not alter the logical capsule ID"
    );
}

#[test]
fn global_eviction_retires_the_last_owner_index_and_binding_of_a_scope() {
    use crate::store_internal::schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE;

    let fixture = SqliteFixture::new();
    let (store, runtime) = fixture.open();
    let mut last_in_scope = draft("oldest", "oldest work");
    last_in_scope.scope_id = "retired-scope".into();
    write(WritePath::Direct, &store, &runtime, last_in_scope, 10);
    let retired_key = store
        .export_replay_snapshot()
        .unwrap()
        .json_docs
        .into_iter()
        .find(|doc| doc.namespace == "continuity_capsule")
        .expect("oldest owner")
        .key;
    let fill = (1..MAX_CONTINUITY_CAPSULES)
        .map(|n| {
            let mut work = draft(&format!("run-{n}"), &format!("work {n}"));
            work.scope_id = format!("scope-{}", n / MAX_CONTINUITY_CAPSULES_PER_SCOPE);
            work
        })
        .collect::<Vec<_>>();
    for chunk in fill.chunks(MAX_CONTINUITY_CAPSULES_PER_SCOPE) {
        write_batch(WritePath::Direct, &store, &runtime, chunk, 20);
    }
    assert_eq!(all(&store).len(), MAX_CONTINUITY_CAPSULES);
    let pending = draft("competing", "competing work");
    let (effect, _) = capsule_effect(&all(&store), &[pending], 21);
    let stale = runtime
        .plan_self_runtime_non_soul_effects(&[effect], 21)
        .unwrap();
    let (winner, other_runtime) = fixture.open();
    write(
        WritePath::PostTurn,
        &winner,
        &other_runtime,
        draft("winning", "newest work"),
        21,
    );
    let error = commit(&runtime, stale).expect_err("concurrent eviction requires a new plan");
    drop((store, runtime, winner, other_runtime));
    let (reopened, _) = fixture.open();
    let records = all(&reopened);
    assert_eq!(records.len(), MAX_CONTINUITY_CAPSULES);
    assert!(records.iter().any(|row| row.run_id == "winning"));
    assert!(records.iter().all(|row| row.run_id != "competing"));
    let snapshot = reopened.export_replay_snapshot().unwrap();
    assert!(
        snapshot.json_docs.iter().all(|doc| {
            (doc.namespace != "continuity_capsule" || doc.key != retired_key)
                && (doc.namespace != ContinuityCapsuleScopeIndex::NAMESPACE
                    || doc.value["scope_id"] != "retired-scope")
                && (doc.namespace != RECALL_OWNER_SCOPE_BINDING_NAMESPACE
                    || doc.value["owner_key"] != retired_key)
        }),
        "evicting a scope's last owner must retire its index and binding"
    );
    assert_scope_indexes_match_owners(&reopened);
    assert!(
        matches!(
            error,
            Error::Conflict {
                stage: "memory_write_transaction_precondition_failed",
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn concurrent_insert_or_same_second_update_in_a_sibling_scope_rejects_stale_plans() {
    for update_existing in [false, true] {
        let fixture = SqliteFixture::new();
        let (first, first_runtime) = fixture.open();
        let (second, second_runtime) = fixture.open();
        write(
            WritePath::Direct,
            &first,
            &first_runtime,
            draft("own-run", "original"),
            20,
        );
        let mut sibling = draft("sibling-run", "sibling chat work");
        sibling.scope_id = "chat-b".into();
        sibling.source_chat_id = "chat-b".into();
        if update_existing {
            write(
                WritePath::Direct,
                &first,
                &first_runtime,
                sibling.clone(),
                20,
            );
        }
        let pending = draft("own-run", "proposed update");
        let (effect, _) = capsule_effect(&all(&first), std::slice::from_ref(&pending), 20);
        let physical = first_runtime
            .plan_self_runtime_non_soul_effects(std::slice::from_ref(&effect), 20)
            .expect("translate a current Core effect");
        sibling.summary = "Winning sibling write".into();
        write(WritePath::Direct, &second, &second_runtime, sibling, 20);
        let current = all(&second);
        let events = second
            .platform()
            .read_events()
            .expect("events after winning commit");
        let error = commit(&first_runtime, physical).expect_err("committing a stale physical plan");
        assert_eq!(
            error.stage(),
            "memory_write_transaction_precondition_failed"
        );
        assert!(
            first_runtime
                .plan_self_runtime_non_soul_effects(&[effect], 20)
                .is_err(),
            "a stale Core effect must fail when translated"
        );
        assert_same_capsules(all(&first), current);
        assert_eq!(
            first.platform().read_events().unwrap(),
            events,
            "conflicts must be atomic"
        );
        write(WritePath::PostTurn, &first, &first_runtime, pending, 20);
        drop((first, first_runtime, second, second_runtime));
        let (reopened, _) = fixture.open();
        assert_eq!(load(&reopened)[0].topic, "proposed update");
        assert_scope_indexes_match_owners(&reopened);
    }
}

#[test]
fn a_missing_binding_for_an_unchanged_owner_is_reported_as_corruption() {
    use crate::store_internal::schema::{
        recall_owner_scope_binding_key, RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
    };

    let fixture = SqliteFixture::new();
    let (store, runtime) = fixture.open();
    let full = (0..MAX_CONTINUITY_CAPSULES_PER_SCOPE)
        .map(|n| draft(&format!("run-{n}"), &format!("work {n}")))
        .collect::<Vec<_>>();
    write_batch(WritePath::Direct, &store, &runtime, &full, 10);
    let before = all(&store);
    let events = store.platform().read_events().unwrap();
    let (effect, _) = capsule_effect(&before, &[draft("new", "new work")], 11);
    let plan = runtime
        .plan_self_runtime_non_soul_effects(&[effect], 11)
        .unwrap();
    let retired_key = plan
        .mutations
        .iter()
        .find_map(|mutation| match mutation {
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == "continuity_capsule" =>
            {
                Some(key)
            }
            _ => None,
        })
        .expect("the full scope must evict one owner");
    let binding =
        recall_owner_scope_binding_key("json", "continuity_capsule", retired_key).unwrap();
    let db = rusqlite::Connection::open(fixture.0.join("store.sqlite3")).unwrap();
    assert_eq!(
        db.execute(
            "DELETE FROM bm_kv_rows WHERE namespace = ?1 AND key = ?2",
            [RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding],
        )
        .unwrap(),
        1
    );
    drop(db);

    let error =
        commit(&runtime, plan).expect_err("the owner still exists but its binding is corrupt");
    assert!(
        matches!(
            error,
            Error::Config {
                stage: "recall_owner_scope_binding",
                ..
            }
        ),
        "{error:?}"
    );
    assert_same_capsules(all(&store), before);
    assert_eq!(store.platform().read_events().unwrap(), events);
}

#[test]
fn streamed_subject_archive_preserves_capsules_indexes_and_bindings_through_restore_and_import() {
    use crate::store_internal::schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE;
    use crate::{MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};
    use std::ops::ControlFlow;

    let source = SqliteFixture::new();
    source.register_space("owner-default", "agent:capsule-agent", &["sibling"]);
    let (store, runtime) = source.open();
    write_batch(
        WritePath::PostTurn,
        &store,
        &runtime,
        &[draft("run-a", "release"), draft("run-b", "release")],
        20,
    );
    let expected = all(&store);
    let (foreign, foreign_runtime) = source.open_for("owner-default", "sibling");
    let mut sibling = draft("run-a", "release");
    sibling.summary = "sibling-only capsule".into();
    write(
        WritePath::Direct,
        &foreign,
        &foreign_runtime,
        sibling.clone(),
        20,
    );
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let archive = source.0.join("subject.bm");
    runtime
        .export_memory_space_stream(
            MemorySpaceExportRequest {
                scope: scope.clone(),
                private_material_policy: policy,
            },
            &archive,
            |_| ControlFlow::Continue(()),
        )
        .expect("export subject stream");

    let restored = SqliteFixture::new();
    runtime
        .restore_memory_space_stream_to_new_sqlite(
            scope.clone(),
            policy,
            &archive,
            &restored.0.join("store.sqlite3"),
            |_| ControlFlow::Continue(()),
        )
        .expect("restore subject stream to new SQLite");
    // Check the published store before a builder can initialize anything.
    let authority = |fixture: &SqliteFixture| {
        fixture
            .handle()
            .subject_authority_root(runtime.memory_space_id())
            .unwrap()
            .expect("persisted subject authority")
    };
    let original = authority(&source);
    let recovered = authority(&restored);
    assert_eq!(recovered.registry, original.registry);
    assert_eq!(recovered.revision, original.revision);
    assert_ne!(recovered.store_incarnation, original.store_incarnation);
    let (restored_store, _) = restored.open();
    assert_same_capsules(all(&restored_store), expected.clone());
    assert_scope_indexes_match_owners(&restored_store);
    let snapshot = restored_store
        .export_replay_snapshot()
        .expect("restored Store");
    let binding_count = snapshot
        .json_docs
        .iter()
        .filter(|doc| {
            doc.namespace == RECALL_OWNER_SCOPE_BINDING_NAMESPACE
                && doc.value["owner_namespace"] == "continuity_capsule"
        })
        .count();
    assert_eq!(
        binding_count,
        expected.len(),
        "the restored scope binds each capsule owner"
    );
    assert!(all(&restored.open_for("owner-default", "sibling").0).is_empty());

    let destination = SqliteFixture::new();
    destination.register_space("owner-default", "agent:capsule-agent", &["sibling"]);
    let (other, other_runtime) = destination.open_for("owner-default", "sibling");
    write(WritePath::Direct, &other, &other_runtime, sibling, 21);
    let sibling_before = all(&other);
    drop((other, other_runtime));
    let (target, target_runtime) = destination.open();
    target_runtime
        .import_memory_space_stream(scope.clone(), policy, &archive, |_| {
            ControlFlow::Continue(())
        })
        .expect("import into mounted subject");
    assert_same_capsules(all(&target), expected);
    let mut older = draft("run-a", "before archive");
    older.summary = "Local state before the archive".into();
    write_batch(
        WritePath::Direct,
        &target,
        &target_runtime,
        &[older, draft("local-only", "local work")],
        22,
    );
    let target_before = all(&target);
    let error = target_runtime
        .import_memory_space_stream(scope, policy, &archive, |_| ControlFlow::Continue(()))
        .expect_err("preserve changed mounted owners");
    assert!(
        matches!(
            error,
            Error::Conflict {
                stage: "memory_space_archive_stream",
                ..
            }
        ),
        "{error:?}"
    );
    drop((target, target_runtime));
    let (target, _) = destination.open();
    assert_same_capsules(all(&target), target_before);
    assert_scope_indexes_match_owners(&target);
    assert_same_capsules(
        all(&destination.open_for("owner-default", "sibling").0),
        sibling_before,
    );
}

#[test]
fn streaming_export_rejects_an_orphan_capsule_before_publishing_the_file() {
    use crate::{MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};

    let fixture = SqliteFixture::new();
    let (store, runtime) = fixture.open();
    write(
        WritePath::Direct,
        &store,
        &runtime,
        draft("run-a", "release"),
        10,
    );
    let archive = fixture.0.join("invalid.bm");
    let db = rusqlite::Connection::open(fixture.0.join("store.sqlite3")).unwrap();
    assert_eq!(
        db.execute(
            "DELETE FROM bm_kv_rows WHERE namespace = ?1",
            [ContinuityCapsuleScopeIndex::NAMESPACE]
        )
        .unwrap(),
        1
    );
    drop(db);
    let error = runtime
        .export_memory_space_stream(
            MemorySpaceExportRequest {
                scope: MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id())
                    .unwrap(),
                private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            },
            &archive,
            |_| std::ops::ControlFlow::Continue(()),
        )
        .expect_err("a capsule without its scope index is an incomplete archive");
    assert_eq!(error.stage(), "store_scoped_archive_documents");
    assert!(
        !archive.exists(),
        "the incomplete stream must never be published"
    );
}
