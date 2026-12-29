use super::support;
use bm_core::memory::canonical_recall_evidence_group;
use bm_core::resource::{
    HostRuntimeResourceProbe, RuntimeResourceObservation, RuntimeResourceProbe,
};
use bm_sdk::{
    governed_evidence_document_content_digest, GovernedEvidenceDocumentChunk,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentSourceKind, MemoryArchiveScope,
    MemoryEvidenceAuthority, MemoryEvidenceDocumentMutation, MemoryEvidenceDocumentReadRequest,
    MemoryIdentity, MemoryPrivacyClass, MemoryRuntime, MemoryScope, MemorySpaceExportRequest,
    MemorySpaceImportRequest, MemorySpacePrivateMaterialPolicy, MemoryStoreHandle,
    MemoryWriteRequest, NoopMemoryAuditSink, StoreBackendConfig, SystemMemoryClock,
};
use rusqlite::{Connection, OpenFlags};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const MIB: u64 = 1024 * 1024;
const VOLUME_BYTES: u64 = 16 * MIB;
const RESERVE_BYTES: u64 = 8 * MIB;

// The probe measures every file in a bounded test directory, including SQLite's sidecars.
// The runtime still compiles and authenticates its own report from this raw observation.
struct QuotaDirectory {
    root: PathBuf,
    host: HostRuntimeResourceProbe,
    samples: AtomicUsize,
}

impl QuotaDirectory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "bm-sqlite-watermark-{}-{suffix}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let host = HostRuntimeResourceProbe::for_persistent_filesystem(&root).unwrap();
        Self {
            root,
            host,
            samples: AtomicUsize::new(0),
        }
    }

    fn available_bytes(&self) -> u64 {
        let used: u64 = self
            .root
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum();
        VOLUME_BYTES.saturating_sub(used)
    }
}

impl RuntimeResourceProbe for QuotaDirectory {
    fn probe(&self, now_secs: u64) -> bm_sdk::Result<RuntimeResourceObservation> {
        self.samples.fetch_add(1, Ordering::Relaxed);
        let mut sample = self.host.probe(now_secs)?;
        sample.storage_total_bytes = Some(VOLUME_BYTES);
        sample.storage_available_bytes = Some(self.available_bytes());
        sample.ttl_ms = 300_000;
        Ok(sample)
    }
}

impl Drop for QuotaDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn document_request(runtime: &MemoryRuntime, id: &str, body: &str) -> MemoryWriteRequest {
    let locator = format!("opaque://watermark/{id}");
    let group = canonical_recall_evidence_group(id);
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section:body".into(),
        ordinal: 0,
        body: body.into(),
    }];
    let digest = governed_evidence_document_content_digest(&locator, &group, None, body, &chunks);
    MemoryWriteRequest::GovernedEvidenceDocuments {
        mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
            draft: Box::new(GovernedEvidenceDocumentDraft {
                memory_space_id: runtime.memory_space_id().into(),
                mounted_subject_id: runtime.subject_id().into(),
                document_id: id.into(),
                scope: Default::default(),
                collection_id: None,
                logical_document_id: None,
                part_index: None,
                part_count: None,
                valid_from: None,
                valid_until: None,
                source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
                source_locator: locator,
                canonical_evidence_group: group,
                evidence_family_group: None,
                source_revision: 1,
                body: body.into(),
                content_digest: digest,
                chunks,
                authority: MemoryEvidenceAuthority::WorldObservation,
                privacy: MemoryPrivacyClass::SharedWithSubject,
                observed_at: 1_700_000_000,
            }),
        }],
    }
}

fn open_handle(medium: &Arc<QuotaDirectory>) -> bm_sdk::Result<MemoryStoreHandle> {
    let config = StoreBackendConfig::sqlite(
        medium.root.join("memory.db"),
        support::native_persistent_profile(),
    )
    .unwrap();
    MemoryStoreHandle::open_with_firmware_resource_probe(config, medium.clone())
}

fn runtime_on(store: MemoryStoreHandle) -> MemoryRuntime {
    runtime_for_owner(store, "capacity-owner")
}

fn runtime_for_owner(store: MemoryStoreHandle, owner: &str) -> MemoryRuntime {
    let space = format!("space:{owner}");
    if store
        .subject_authority_root(&space)
        .expect("read watermark subject authority")
        .is_none()
    {
        let registry = bm_sdk::SubjectRegistry::single_agent_default(owner, "capacity-agent")
            .expect("watermark subject registry");
        let _ = store.initialize_subject_registry(registry);
    }
    MemoryRuntime::builder()
        .store(store)
        .identity(MemoryIdentity::new("capacity-agent", owner).unwrap())
        .scope(MemoryScope::new("test", "capacity-chat").unwrap())
        .clock(Arc::new(SystemMemoryClock))
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap()
}

fn open_runtime(medium: &Arc<QuotaDirectory>) -> MemoryRuntime {
    runtime_on(open_handle(medium).expect("nonproduction host probe and real SQLite"))
}

fn observer(medium: &QuotaDirectory) -> Connection {
    Connection::open_with_flags(
        medium.root.join("memory.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}

fn main_file_bytes(db: &Connection) -> u64 {
    let bytes: i64 = db
        .query_row(
            "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
            [],
            |row| row.get(0),
        )
        .unwrap();
    u64::try_from(bytes).expect("SQLite main-file size must be nonnegative")
}

// An independent observer sees changes to any table, including a stray blob, index or event.
fn data_version(db: &Connection) -> i64 {
    db.query_row("PRAGMA data_version", [], |row| row.get(0))
        .unwrap()
}

fn read(runtime: &MemoryRuntime, id: &str) -> bm_sdk::MemoryEvidenceDocumentReadReport {
    runtime
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: runtime.memory_space_id().into(),
            document_ids: vec![id.into()],
        })
        .unwrap()
}

fn store_disk_bytes(medium: &QuotaDirectory) -> u64 {
    [
        "memory.db",
        "memory.db-wal",
        "memory.db-shm",
        "memory.db-journal",
    ]
    .iter()
    .map(|name| {
        std::fs::symlink_metadata(medium.root.join(name))
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .unwrap_or(0)
    })
    .sum()
}

fn checked_write(
    runtime: &MemoryRuntime,
    medium: &QuotaDirectory,
    db: &Connection,
    request: MemoryWriteRequest,
) -> bm_sdk::Result<bm_sdk::SqliteMutationCapacity> {
    let before_version = data_version(db);
    let available = medium.available_bytes();
    let write = match runtime.write(request) {
        Ok(write) => write,
        Err(error) => {
            assert_eq!(error.stage(), "store_medium_capacity", "{error:?}");
            assert_eq!(
                data_version(db),
                before_version,
                "rejected batch committed partial state"
            );
            return Err(error);
        }
    };
    assert!(write.accepted);
    assert_eq!(write.changed, 1);
    let tx = write.transaction.expect("one committed governed batch");
    assert!(!tx.partial_write);
    assert_ne!(data_version(db), before_version);
    assert!(
        medium.available_bytes() >= RESERVE_BYTES,
        "committed below the SQLite safety watermark"
    );
    let capacity = tx
        .budget_report
        .sqlite
        .expect("SQLite transaction capacity");
    assert!(
        capacity.available_growth_bytes <= available.saturating_sub(RESERVE_BYTES),
        "capacity={capacity:?} available={available}"
    );
    assert!(capacity.main_file_bytes > 0);
    Ok(capacity)
}

fn write_until_watermark(
    runtime: &MemoryRuntime,
    medium: &QuotaDirectory,
    db: &Connection,
    body: &str,
) -> (String, MemoryWriteRequest) {
    let report_id = runtime.runtime_budget().report_id;
    for index in 0..64 {
        assert_eq!(runtime.runtime_budget().report_id, report_id);
        let id = format!("evidence:watermark:{index}");
        let intent = document_request(runtime, &id, body);
        if checked_write(runtime, medium, db, intent.clone()).is_err() {
            assert!(
                index >= 2,
                "two growth writes must fit before crossing the watermark"
            );
            return (id, intent);
        }
    }
    panic!("growth must exhaust the shared resource sample");
}

fn refresh_and_retry(
    runtime: &MemoryRuntime,
    medium: &QuotaDirectory,
    db: &Connection,
    rejected: MemoryWriteRequest,
) {
    let old_id = runtime.runtime_budget().report_id;
    let existing = store_disk_bytes(medium);
    assert!(existing > 0);
    let fresh = runtime.refresh_runtime_resource_snapshot().unwrap();
    let report = runtime.runtime_budget();
    assert_ne!(report.report_id, old_id);
    let headroom = report.filesystem_headroom.expect("SQLite volume");
    assert_eq!(fresh.sampled_store_file_bytes, Some(existing));
    assert_eq!(
        fresh.storage_available_bytes,
        Some(medium.available_bytes())
    );
    assert_eq!(headroom.available_bytes, medium.available_bytes());
    assert_eq!(headroom.reserve_bytes, RESERVE_BYTES);
    assert_eq!(
        headroom.writable_growth_bytes,
        headroom.available_bytes - headroom.reserve_bytes
    );
    checked_write(runtime, medium, db, rejected)
        .expect("same runtime and previously rejected request");
}

#[test]
fn sqlite_public_large_store_accepts_sparse_overwrite_near_watermark() {
    let medium = Arc::new(QuotaDirectory::new());
    let handle = open_handle(&medium).unwrap();
    let runtime = runtime_on(handle.clone());
    let ballast = runtime_for_owner(handle, "unrelated-owner");
    let db = observer(&medium);
    let id = "evidence:sparse";
    checked_write(
        &runtime,
        &medium,
        &db,
        document_request(&runtime, id, "original"),
    )
    .unwrap();
    let body = "Capacity ballast material. ".repeat(768);
    for index in 0..64 {
        if main_file_bytes(&db) >= 2 * MIB {
            break;
        }
        let key = format!("evidence:ballast:{index}");
        checked_write(
            &ballast,
            &medium,
            &db,
            document_request(&ballast, &key, &body),
        )
        .unwrap();
    }
    let main_len = main_file_bytes(&db);
    assert!(main_len >= 2 * MIB);
    let update = |revision, body| {
        let mut request = document_request(&runtime, id, body);
        let MemoryWriteRequest::GovernedEvidenceDocuments { mutations } = &mut request else {
            unreachable!()
        };
        let MemoryEvidenceDocumentMutation::Upsert { draft } = &mut mutations[0] else {
            unreachable!()
        };
        draft.source_revision = revision;
        request
    };
    let before_disk = store_disk_bytes(&medium);
    let measured = runtime
        .write(update(2, "changed"))
        .unwrap()
        .transaction
        .unwrap()
        .budget_report
        .sqlite
        .unwrap();
    let growth = store_disk_bytes(&medium).saturating_sub(before_disk);
    let allowance = 192 * 1024;
    assert!(
        growth <= allowance,
        "main={main_len}, growth={growth}, measured={measured:?}"
    );
    let blocker = std::fs::File::create(medium.root.join("other-user-data")).unwrap();
    blocker
        .set_len(medium.available_bytes() - RESERVE_BYTES - allowance)
        .unwrap();
    let snapshot = runtime.refresh_runtime_resource_snapshot().unwrap();
    assert_eq!(
        snapshot.storage_available_bytes.unwrap() - RESERVE_BYTES,
        allowance
    );
    let capacity = checked_write(&runtime, &medium, &db, update(3, "updated"))
        .expect("sparse update fits this volume");
    eprintln!("sparse SDK update: prior main {main_len} bytes, {capacity:?}");
    assert_eq!(read(&runtime, id).documents[0].body, "updated");
}

#[test]
fn sqlite_public_sdk_rejects_cumulative_growth_and_recovers_after_refresh() {
    let medium = Arc::new(QuotaDirectory::new());
    let blocker = medium.root.join("other-user-data");
    std::fs::write(&blocker, vec![0x67; 6 * MIB as usize]).unwrap();
    let runtime = open_runtime(&medium);
    let db = observer(&medium);
    let samples = medium.samples.load(Ordering::Relaxed);
    assert!(samples > 0);
    let body = "Storage capacity evidence. ".repeat(768);
    let (id, rejected) = write_until_watermark(&runtime, &medium, &db, &body);
    let before_read = data_version(&db);
    let first = read(&runtime, "evidence:watermark:0");
    assert!(first.store_snapshot_consistent);
    assert_eq!(first.documents.first().unwrap().body, body);
    let missing = read(&runtime, &id);
    assert!(missing.documents.is_empty());
    assert_eq!(missing.missing_document_ids, [id.clone()]);
    assert_eq!(
        data_version(&db),
        before_read,
        "reading at the watermark wrote to SQLite"
    );
    assert_eq!(medium.samples.load(Ordering::Relaxed), samples);

    std::fs::remove_file(blocker).unwrap();
    refresh_and_retry(&runtime, &medium, &db, rejected);
    assert_eq!(read(&runtime, &id).documents.first().unwrap().body, body);
    assert_eq!(medium.samples.load(Ordering::Relaxed), samples + 1);
}

#[test]
fn sqlite_public_sdk_accounts_for_other_connections_since_sampling() {
    let medium = Arc::new(QuotaDirectory::new());
    let blocker = medium.root.join("other-user-data");
    std::fs::write(&blocker, vec![0x67; 6 * MIB as usize]).unwrap();
    let first = open_runtime(&medium);
    let db = observer(&medium);
    let existing = store_disk_bytes(&medium);
    assert!(existing > 0);
    let peer = open_runtime(&medium);
    assert_eq!(
        peer.runtime_resource_snapshot().sampled_store_file_bytes,
        Some(existing)
    );
    let baseline = first.refresh_runtime_resource_snapshot().unwrap();
    assert_eq!(
        baseline.sampled_store_file_bytes,
        Some(store_disk_bytes(&medium))
    );
    let samples = medium.samples.load(Ordering::Relaxed);

    let body = "Shared capacity evidence. ".repeat(768);
    for id in ["evidence:peer:0", "evidence:peer:1"] {
        checked_write(&peer, &medium, &db, document_request(&peer, id, &body)).unwrap();
    }
    assert!(medium.available_bytes() < baseline.storage_available_bytes.unwrap());
    assert_eq!(read(&first, "evidence:peer:0").documents[0].body, body);
    let (id, rejected) = write_until_watermark(&first, &medium, &db, &body);
    checked_write(&peer, &medium, &db, rejected.clone())
        .expect_err("the peer must see the first writer's committed growth");
    assert_eq!(read(&peer, &id).missing_document_ids, [id.clone()]);
    assert_eq!(medium.samples.load(Ordering::Relaxed), samples);

    std::fs::remove_file(blocker).unwrap();
    refresh_and_retry(&first, &medium, &db, rejected);
    assert_eq!(read(&peer, &id).documents[0].body, body);
    assert_eq!(medium.samples.load(Ordering::Relaxed), samples + 1);
}

#[test]
fn sqlite_public_fresh_schema_enforces_space_and_leaves_no_partial_database() {
    let medium = Arc::new(QuotaDirectory::new());
    let blocker = medium.root.join("other-user-data");
    for available in [RESERVE_BYTES - 4096, RESERVE_BYTES, RESERVE_BYTES + 16_384] {
        // The last allowance can initialize a few pages but cannot commit the schema.
        let occupied = VOLUME_BYTES - available;
        std::fs::write(&blocker, vec![0x67; occupied as usize]).unwrap();
        let before = medium.available_bytes();
        assert_eq!(before, available);
        let Err(error) = open_handle(&medium) else {
            panic!("opening a fresh database requires writable space above the reserve");
        };
        assert_eq!(error.stage(), "store_medium_capacity", "{error:?}");
        let entries: Vec<_> = medium
            .root
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(
            entries,
            [blocker.clone()],
            "fresh database or SQLite sidecar survived"
        );
        assert_eq!(medium.available_bytes(), before);
    }
}

#[test]
fn sqlite_public_scoped_archive_replace_at_the_watermark_preserves_documents_and_events() {
    let medium = Arc::new(QuotaDirectory::new());
    let handle = open_handle(&medium).unwrap();
    let runtime = runtime_on(handle.clone());
    let db = observer(&medium);
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let old_id = "evidence:in-archive";
    let target_id = "evidence:only-in-target";
    checked_write(
        &runtime,
        &medium,
        &db,
        document_request(&runtime, old_id, "Original archive material."),
    )
    .unwrap();
    let export = runtime
        .export_memory_space(MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: policy,
        })
        .unwrap();
    assert!(export
        .archive
        .contains_json_namespace("governed_evidence_documents"));
    let restore = MemorySpaceImportRequest {
        scope: scope.clone(),
        expected_private_material_policy: policy,
        archive: export.archive,
    };
    checked_write(
        &runtime,
        &medium,
        &db,
        document_request(&runtime, target_id, "Material absent from the archive."),
    )
    .unwrap();
    let before = handle.export_replay_snapshot().unwrap();
    assert!(!before.events.is_empty());
    let blocker = medium.root.join("other-user-data");
    std::fs::write(
        &blocker,
        vec![0x67; (VOLUME_BYTES - RESERVE_BYTES) as usize],
    )
    .unwrap();
    let fresh = runtime.refresh_runtime_resource_snapshot().unwrap();
    assert!(fresh.storage_available_bytes.unwrap() < RESERVE_BYTES);
    let before_version = data_version(&db);
    let error = runtime
        .import_memory_space(restore.clone())
        .expect_err("scoped replacement requires room for its transaction");
    assert_eq!(error.stage(), "store_medium_capacity", "{error:?}");
    assert_eq!(data_version(&db), before_version);
    assert_eq!(handle.export_replay_snapshot().unwrap(), before);
    assert_eq!(
        read(&runtime, target_id).documents[0].body,
        "Material absent from the archive."
    );

    std::fs::remove_file(blocker).unwrap();
    runtime.refresh_runtime_resource_snapshot().unwrap();
    let restored = runtime
        .import_memory_space(restore)
        .expect("same governed archive after releasing space");
    assert_eq!(restored.imported_scope, scope);
    assert_eq!(
        read(&runtime, old_id).documents[0].body,
        "Original archive material."
    );
    assert_eq!(read(&runtime, target_id).missing_document_ids, [target_id]);
}

#[test]
fn existing_sqlite_mount_reports_capacity_read_only_and_recovers_in_place() {
    let medium = Arc::new(QuotaDirectory::new());
    let path = medium.root.join("memory.db");
    let old_id = "evidence:read-at-watermark";
    let handle = open_handle(&medium).unwrap();
    assert_eq!(
        handle.open_report().mount_mode,
        bm_sdk::StoreMountMode::ReadWrite
    );
    assert!(handle.open_report().open_event_id.is_none());
    let runtime = runtime_on(handle);
    runtime
        .write(document_request(&runtime, old_id, "original text"))
        .unwrap();
    let persisted_events: i64 = observer(&medium)
        .query_row("SELECT count(*) FROM bm_events", [], |row| row.get(0))
        .unwrap();
    assert!(persisted_events > 0);
    drop(runtime);

    let blocker = medium.root.join("other-user-data");
    std::fs::File::create(&blocker)
        .unwrap()
        .set_len(medium.available_bytes() - RESERVE_BYTES)
        .unwrap();
    let image = std::fs::read(&path).unwrap();
    let db = observer(&medium);
    let version = data_version(&db);
    let handle = open_handle(&medium).expect("existing clean store can mount at the watermark");
    assert_eq!(
        handle.open_report().mount_mode,
        bm_sdk::StoreMountMode::ReadOnlyCapacity
    );
    assert!(handle.open_report().open_event_id.is_none());
    let runtime = runtime_on(handle);
    assert_eq!(read(&runtime, old_id).documents[0].body, "original text");
    let request = document_request(&runtime, "evidence:after-refresh", "new text");
    let error = runtime.write(request.clone()).unwrap_err();
    assert_eq!(error.stage(), "store_medium_capacity");
    assert_eq!(std::fs::read(&path).unwrap(), image);
    assert_eq!(data_version(&db), version);
    std::fs::remove_file(blocker).unwrap();
    refresh_and_retry(&runtime, &medium, &db, request);
    assert_eq!(
        read(&runtime, "evidence:after-refresh").documents[0].body,
        "new text"
    );
}

#[path = "sqlite_watermark/readonly_catalog.rs"]
mod readonly_catalog;

#[test]
fn mounted_archive_hidden_batch_hits_live_watermark_before_publication_and_retries() {
    use std::ops::ControlFlow;
    let medium = Arc::new(QuotaDirectory::new());
    let runtime = runtime_on(open_handle(&medium).unwrap());
    let db = observer(&medium);
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let id = "evidence:staged-watermark";
    checked_write(
        &runtime,
        &medium,
        &db,
        document_request(&runtime, id, "material before hidden publication"),
    )
    .unwrap();
    let archive = medium.root.join("watermark.bm");
    let sent = runtime
        .export_memory_space_stream(
            MemorySpaceExportRequest {
                scope: scope.clone(),
                private_material_policy: policy,
            },
            &archive,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
    let original = read(&runtime, id);
    let snapshot = || {
        db.query_row(
            "SELECT generation,(SELECT count(*) FROM bm_kv),(SELECT count(*) FROM bm_events) FROM bm_meta WHERE id = 1",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
        )
        .unwrap()
    };
    let before = snapshot();
    let blocker = std::fs::File::create(medium.root.join("other-user-data")).unwrap();
    let mut limited = false;
    let failure = runtime
        .import_memory_space_stream(scope.clone(), policy, &archive, |_| {
            if !limited {
                blocker
                    .set_len(medium.available_bytes() - RESERVE_BYTES - 1)
                    .unwrap();
                runtime.refresh_runtime_resource_snapshot().unwrap();
                limited = true;
            }
            ControlFlow::Continue(())
        })
        .unwrap_err();
    assert!(limited);
    assert_eq!(failure.stage(), "store_medium_capacity", "{failure}");
    assert_eq!(snapshot(), before);
    assert_eq!(read(&runtime, id), original);
    blocker.set_len(0).unwrap();
    runtime.refresh_runtime_resource_snapshot().unwrap();
    let restored = runtime
        .import_memory_space_stream(scope, policy, &archive, |_| ControlFlow::Continue(()))
        .unwrap();
    assert_eq!(sent, restored);
    assert_eq!(read(&runtime, id), original);
}

#[test]
fn sqlite_authority_headroom_blocks_delete_only_batch_on_read_write_store() {
    use bm_sdk::nonproduction_replay_harness::{
        ReplayGovernedBatch, ReplayGovernedMutation, StoreEventScope, StorePlatform,
    };

    let medium = Arc::new(QuotaDirectory::new());
    let config = StoreBackendConfig::sqlite(
        medium.root.join("memory.db"),
        support::native_persistent_profile(),
    )
    .unwrap();
    let store = StorePlatform::open_with_firmware_resource_probe(config, Some(medium.clone()))
        .expect("open read-write sqlite store");
    assert_eq!(
        store.open_report().mount_mode,
        bm_sdk::StoreMountMode::ReadWrite
    );
    let seed = ReplayGovernedBatch {
        transaction_id: "txn-seed-delete-headroom".to_string(),
        operation: "skill_meta.write".to_string(),
        scope: StoreEventScope::system("skill_meta.write"),
        mutations: vec![ReplayGovernedMutation::PutJson {
            namespace: "skill_meta".to_string(),
            key: "order".to_string(),
            value: serde_json::json!({"order": ["alpha"]}),
        }],
    };
    store
        .commit_governed_batch_for_nonproduction_harness(seed, &[])
        .expect("seed json doc");

    let blocker = medium.root.join("headroom-blocker");
    std::fs::File::create(&blocker)
        .unwrap()
        .set_len(medium.available_bytes() - RESERVE_BYTES - 1)
        .unwrap();
    store
        .refresh_runtime_resource_snapshot_for_nonproduction_harness()
        .expect("refresh to 1 byte headroom");

    let delete_batch = ReplayGovernedBatch {
        transaction_id: "txn-delete-only-low-headroom".to_string(),
        operation: "skill_meta.delete".to_string(),
        scope: StoreEventScope::system("skill_meta.delete"),
        mutations: vec![ReplayGovernedMutation::DeleteJson {
            namespace: "skill_meta".to_string(),
            key: "order".to_string(),
        }],
    };
    let del_err = store
        .commit_governed_batch_for_nonproduction_harness(delete_batch.clone(), &[])
        .expect_err("delete-only batch must fail closed at 1-byte headroom");
    assert_eq!(del_err.stage(), "store_medium_capacity", "{del_err}");
    assert_eq!(store.read_json_namespace("skill_meta").unwrap().len(), 1);

    std::fs::remove_file(blocker).unwrap();
    store
        .refresh_runtime_resource_snapshot_for_nonproduction_harness()
        .expect("refresh after freeing space");
    store
        .commit_governed_batch_for_nonproduction_harness(delete_batch, &[])
        .expect("delete-only batch succeeds after space recovery");
    assert!(store.read_json_namespace("skill_meta").unwrap().is_empty());
}
