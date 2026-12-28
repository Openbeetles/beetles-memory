use super::{midturn_camera, support};
use bm_sdk::{MemoryStoreHandle, StoreBackendConfig};
use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

fn check_streams(store: MemoryStoreHandle, root: &std::path::Path) {
    use bm_sdk::{
        MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy as Policy,
    };
    use std::ops::ControlFlow;
    let runtime = super::runtime(store.clone());
    let live = store
        .subject_authority_root(runtime.memory_space_id())
        .unwrap()
        .unwrap();
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let requester = super::primary_human_subject_id("owner-default");
    for (name, policy, media) in [
        ("public", Policy::ExcludePrivate, false),
        ("semantic", Policy::IncludePrivate, false),
        ("media", Policy::IncludePrivate, true),
    ] {
        let request = MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: policy,
        };
        let path = root.join(format!("{name}.bm"));
        let whole = if media {
            runtime.export_memory_space_with_visual_media(request.clone())
        } else {
            runtime.export_memory_space(request.clone())
        }
        .unwrap()
        .archive;
        let stream = if media {
            runtime.export_memory_space_stream_with_visual_media(request, &path, |_| {
                ControlFlow::Continue(())
            })
        } else {
            runtime.export_memory_space_stream(request, &path, |_| ControlFlow::Continue(()))
        }
        .unwrap();
        assert_eq!(stream.events, whole.root().event_count as u64);
        let target = root.join(format!("{name}.sqlite3"));
        let report = runtime
            .restore_memory_space_stream_to_new_sqlite(
                scope.clone(),
                policy,
                &path,
                &target,
                |_| ControlFlow::Continue(()),
            )
            .unwrap();
        assert_eq!(stream, report);
        let config = StoreBackendConfig::sqlite(&target, support::host_test_profile()).unwrap();
        let target_store = support::open_memory_store(config).unwrap();
        let authority = target_store
            .subject_authority_root(runtime.memory_space_id())
            .unwrap()
            .unwrap();
        assert_eq!(authority.registry, live.registry);
        assert_eq!(authority.revision, live.revision);
        assert_ne!(authority.store_incarnation, live.store_incarnation);
        let restored = super::runtime(target_store);
        let mounted_path = root.join(format!("{name}-mounted.sqlite3"));
        let mounted_config =
            StoreBackendConfig::sqlite(&mounted_path, support::host_test_profile()).unwrap();
        let mounted = super::runtime(support::open_memory_store(mounted_config.clone()).unwrap());
        let observer = super::runtime(support::open_memory_store(mounted_config).unwrap());
        assert_eq!(
            mounted
                .import_memory_space_stream(
                    scope.clone(),
                    policy,
                    &path,
                    |_| ControlFlow::Continue(())
                )
                .unwrap(),
            report
        );
        let observations = restored.list_visual_memory(&requester).unwrap();
        assert_eq!(
            observer.list_visual_memory(&requester).unwrap(),
            observations
        );
        if policy == Policy::ExcludePrivate {
            assert!(observations.is_empty());
        } else {
            assert_eq!(observations.len(), 1);
            let bytes = restored
                .read_visual_memory_media(&requester, &observations[0].source)
                .unwrap();
            assert_eq!(bytes.map(|(_, bytes)| bytes), media.then(super::png));
            assert_eq!(
                observer
                    .read_visual_memory_media(&requester, &observations[0].source)
                    .unwrap()
                    .map(|(_, bytes)| bytes),
                media.then(super::png)
            );
            let source = observations[0].source.clone();
            assert!(
                mounted
                    .forget_visual_memory(&requester, source.clone(), "sqlite-withdraw")
                    .unwrap()
                    .deleted
            );
            assert!(
                observer
                    .forget_visual_memory(&requester, source.clone(), "sqlite-withdraw")
                    .unwrap()
                    .replayed
            );
            let err = mounted
                .import_memory_space_stream(scope.clone(), policy, &path, |_| {
                    ControlFlow::Continue(())
                })
                .unwrap_err();
            let bm_sdk::Error::Other {
                stage,
                source: conflict,
            } = err
            else {
                panic!("expected protected transcript conflict, got {err}")
            };
            assert_eq!(stage, "memory_space_import");
            assert_eq!(
                conflict.downcast_ref::<bm_sdk::MemorySpaceImportConflict>(),
                Some(&bm_sdk::MemorySpaceImportConflict::ExistingTranscriptDiffers)
            );
            let withdrawn = observer
                .read_visual_memory_media(&requester, &source)
                .unwrap_err();
            assert_eq!(withdrawn.stage(), "visual_memory_management");
            assert!(withdrawn.to_string().contains("withdrawn"));
            assert!(observer.list_visual_memory(&requester).unwrap().is_empty());
        }
    }
}

#[test]
fn large_sqlite_visual_authority_detects_corrupt_media_and_missing_reverse_links() {
    let root = std::env::temp_dir().join(format!(
        "bm-visual-maintenance-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let profile = support::host_test_profile();
    let source_path = root.join("source.sqlite3");
    let config = StoreBackendConfig::sqlite(&source_path, profile).unwrap();
    let store = support::open_memory_store(config).unwrap();
    let archive_source = store.clone();
    let rows = i64::try_from(store.capacity().kv_max_entries).unwrap() + 1;
    midturn_camera(store, || {
        check_streams(archive_source, &root);
        let path = root.join("isolated.sqlite3");
        // The SDK has finished its only write on this connection and the
        // fixture has no other writer. Copy the main DB plus any active WAL
        // sidecar so the isolated copy contains all committed rows.
        assert!(!root.join("source.sqlite3-journal").exists());
        std::fs::copy(&source_path, &path).unwrap();
        let source_wal = std::path::PathBuf::from(format!("{}-wal", source_path.display()));
        if source_wal.exists() {
            let isolated_wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
            std::fs::copy(&source_wal, &isolated_wal).unwrap();
        }
        let config = StoreBackendConfig::sqlite(&path, profile).unwrap();
        let db = Connection::open(&path).unwrap();
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
            INSERT INTO bm_kv(namespace,key,value_json,updated_seq) SELECT 'long_term_extraction_state',printf('unrelated-%d',i),'null',0 FROM n",[rows]).unwrap();
        let report = MemoryStoreHandle::verify_sqlite(&config).unwrap();
        assert!(
            report.is_valid() && report.checked_json > rows as u64 && report.checked_blobs == 1,
            "{report:?}"
        );
        let (media_row, key, bytes): (i64, String, Vec<u8>) = db
            .query_row(
                "SELECT rowid,key,value_blob FROM bm_blobs
            WHERE namespace='perception_media_evidence'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let mut different = bytes.clone();
        different[0] ^= 1;
        let update = |bytes: &[u8]| {
            assert_eq!(
                db.execute(
                    "UPDATE bm_blobs SET value_blob=?1
            WHERE namespace='perception_media_evidence' AND key=?2",
                    rusqlite::params![bytes, key]
                )
                .unwrap(),
                1
            )
        };
        let expect_preserved = |namespace: Option<&str>, rowid: Option<i64>, stage: &str| {
            let contents = std::fs::read(&path).unwrap();
            let outcome = MemoryStoreHandle::repair_sqlite(&config).unwrap();
            assert!(
                !outcome.repaired
                    && outcome.verification.physical_complete
                    && outcome.verification.logical_complete
                    && outcome
                        .verification
                        .findings
                        .iter()
                        .any(|f| f.namespace.as_deref() == namespace
                            && f.row_id == rowid
                            && f.stage == stage
                            && !f.derived_index),
                "{outcome:?}"
            );
            assert!(std::fs::read(&path).unwrap() == contents);
            assert!(!root.join("isolated.sqlite3-journal").exists());
        };
        update(&different);
        expect_preserved(
            Some("perception_media_evidence"),
            Some(media_row),
            "corrupt_blob_checksum",
        );
        expect_preserved(Some("perception_episodes"), None, "perception_episode");
        update(&bytes);
        assert!(MemoryStoreHandle::verify_sqlite(&config)
            .unwrap()
            .is_valid());
        let (key, facet): (String, String) = db
            .query_row(
                "SELECT key,value_json FROM bm_kv WHERE namespace='memory_facet_indexes'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            db.execute(
                "DELETE FROM bm_kv WHERE namespace='memory_facet_indexes' AND key=?1",
                [&key]
            )
            .unwrap(),
            1
        );
        expect_preserved(Some("memory_facet_indexes"), None, "facet_owner_missing");
        db.execute(
            "INSERT INTO bm_kv(namespace,key,value_json,updated_seq) VALUES ('memory_facet_indexes',?1,?2,0)",
            rusqlite::params![key, facet],
        )
        .unwrap();
        assert!(
            db.execute(
                "DELETE FROM bm_kv WHERE namespace='perception_source_dependents'",
                []
            )
            .unwrap()
                > 0
        );
        expect_preserved(Some("perception_episodes"), None, "perception_episode");
        assert_eq!(
            db.execute(
                "DELETE FROM bm_kv WHERE namespace='perception_episodes'",
                []
            )
            .unwrap(),
            1
        );
        expect_preserved(
            Some("perception_media_evidence"),
            None,
            "perception_episode",
        );
    });
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(target_os = "macos")]
fn independent_visual_sources_restore_and_reject_a_missing_reverse_link() {
    use bm_sdk::{
        MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy, ProfileId,
    };
    use std::ops::ControlFlow;
    let root = std::env::temp_dir().join(format!(
        "bm-many-camera-owners-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    struct Owned(std::path::PathBuf);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Owned(root.clone());
    let profile = ProfileId::DesktopMacosStandaloneMemory;
    let config = StoreBackendConfig::sqlite(root.join("camera.db"), profile).unwrap();
    let store = support::open_memory_store(config.clone()).unwrap();
    let runtime = super::runtime(store.clone());
    let db = Connection::open(root.join("camera.db")).unwrap();
    let episodes = 2_i64;
    for ordinal in 1..=episodes {
        let camera = super::runtime(store.clone());
        let turn_id = format!("camera-turn-{ordinal}");
        camera
            .project(bm_sdk::MemoryProjectionRequest {
                binding: bm_sdk::ProceduralProjectionBindingV1::Turn {
                    turn_id: turn_id.clone(),
                },
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                user_query: "请核对上一条画面与当前镜头".into(),
                system_max_len: 12_000,
                recent_messages_limit: 8,
                pressure: bm_sdk::PressureLevel::Normal,
                mode_input: Default::default(),
                structured_query_facets: vec![],
                tool_registry_refs: vec![],
            })
            .unwrap();
        super::commit_camera_turn(
            &camera,
            &turn_id,
            &format!("camera-episode-{ordinal}"),
            if ordinal == 1 {
                "left-camera"
            } else {
                "right-camera"
            },
            &format!("请核对独立镜头 {ordinal}。"),
        );
    }
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM bm_kv WHERE namespace='perception_episodes'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, episodes);
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let request = MemorySpaceExportRequest {
        scope: scope.clone(),
        private_material_policy: policy,
    };
    let stream = root.join("checked.bm");
    let target = root.join("checked.sqlite3");
    runtime.refresh_runtime_resource_snapshot().unwrap();
    let report = runtime
        .export_memory_space_stream_with_visual_media(request.clone(), &stream, |_| {
            ControlFlow::Continue(())
        })
        .unwrap();
    runtime.refresh_runtime_resource_snapshot().unwrap();
    assert_eq!(
        runtime
            .restore_memory_space_stream_to_new_sqlite(scope, policy, &stream, &target, |_| {
                ControlFlow::Continue(())
            })
            .unwrap(),
        report
    );
    let restored = Connection::open(target).unwrap();
    let media = |db: &Connection| {
        let mut rows = db
            .prepare("SELECT key,value_blob FROM bm_blobs WHERE namespace='perception_media_evidence' ORDER BY key")
            .unwrap();
        rows.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let source_media = media(&db);
    assert_eq!(source_media.len() as i64, episodes);
    assert_eq!(media(&restored), source_media);
    assert_eq!(db.execute("DELETE FROM bm_kv WHERE namespace='perception_source_dependents' AND key=(SELECT max(key) FROM bm_kv WHERE namespace='perception_source_dependents')",[]).unwrap(),1);
    let rejected = root.join("rejected.bm");
    runtime.refresh_runtime_resource_snapshot().unwrap();
    assert!(runtime
        .export_memory_space_stream_with_visual_media(
            request,
            &rejected,
            |_| ControlFlow::Continue(())
        )
        .is_err());
    assert!(!rejected.exists());
    assert!(!MemoryStoreHandle::verify_sqlite(&config)
        .unwrap()
        .is_valid());
}
