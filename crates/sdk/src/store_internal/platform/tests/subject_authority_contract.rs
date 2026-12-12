use super::*;
use bm_core::memory::{
    authorization::SubjectAuthorityRoot, default_agent_subject_id, SubjectDescriptor,
    SubjectRegistry,
};

fn first(owner: &str) -> SubjectAuthorityRoot {
    SubjectAuthorityRoot::new(
        SubjectRegistry::single_agent_default(owner, "primary-agent").unwrap(),
        11,
    )
    .unwrap()
}

fn extend(root: &SubjectAuthorityRoot, agent: &str) -> SubjectAuthorityRoot {
    let mut registry = root.registry.clone();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id(agent),
            agent,
        ))
        .unwrap();
    root.next(registry).unwrap()
}

fn memory() -> StorePlatform {
    StorePlatform::open(StoreBackendConfig::in_memory(native_production_profile()).unwrap())
        .unwrap()
}

fn exercise_stale_mount(a: &StorePlatform, b: &StorePlatform) {
    let root = first("owner-a");
    let space = &root.registry.memory_space_id;
    a.bootstrap_subject_authority(&root).unwrap();
    assert_eq!(
        b.read_subject_authority(space).unwrap().as_ref(),
        Some(&root)
    );
    let mounted = b.clone().with_subject_authority(Arc::new(root.clone()));
    mounted
        .json_put("session_summary", "proof", &"before")
        .unwrap();
    let next = extend(&root, "agent-b");
    a.compare_exchange_subject_authority(Some(&root), &next)
        .unwrap();
    assert!(b
        .compare_exchange_subject_authority(Some(&root), &extend(&root, "agent-c"))
        .is_err());
    assert!(mounted
        .json_put("session_summary", "proof", &"denied")
        .is_err());
    assert!(mounted.json_delete("session_summary", "proof").is_err());
    assert_eq!(
        a.engine.get_json_value("session_summary", "proof").unwrap(),
        Some(serde_json::json!("before"))
    );
    b.json_put("session_summary", "proof", &"admin").unwrap();
    assert_eq!(b.read_subject_authority(space).unwrap(), Some(next));
}

#[test]
fn bound_writes_check_the_root_without_restricting_the_admin_handle() {
    let admin = memory();
    exercise_stale_mount(&admin, &admin);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn independently_opened_handles_fence_stale_writers_and_reopen_the_winner() {
    let dir = SyntheticStoreDir::create("subject-authority");
    let open = || {
        StorePlatform::open(
            StoreBackendConfig::sqlite(dir.0.join("root.db"), native_production_profile()).unwrap(),
        )
        .unwrap()
    };
    exercise_stale_mount(&open(), &open());
    let root = first("owner-a");
    assert_eq!(
        open()
            .read_subject_authority(&root.registry.memory_space_id)
            .unwrap(),
        Some(extend(&root, "agent-b"))
    );
}

#[test]
fn only_explicit_registration_can_add_another_space() {
    let admin = memory();
    let a = first("owner-a");
    let b = first("owner-b");
    admin.bootstrap_subject_authority(&a).unwrap();
    assert!(admin.bootstrap_subject_authority(&b).is_err());
    admin.compare_exchange_subject_authority(None, &b).unwrap();
    assert!(admin.compare_exchange_subject_authority(None, &a).is_err());
    for root in [&a, &b] {
        assert_eq!(
            admin
                .read_subject_authority(&root.registry.memory_space_id)
                .unwrap()
                .as_ref(),
            Some(root)
        );
    }
}

#[test]
fn a_nonempty_store_without_authority_cannot_bootstrap() {
    let admin = memory();
    admin
        .json_put("session_summary", "existing", &"old")
        .unwrap();
    assert!(admin
        .bootstrap_subject_authority(&first("owner-a"))
        .is_err());
    assert!(!admin.has_subject_authority_directory().unwrap());
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn generic_writes_and_archive_restore_cannot_issue_or_erase_authority() {
    let admin = memory();
    let root = first("owner-a");
    let space = &root.registry.memory_space_id;
    let ns = subject_authority::NAMESPACE;
    admin.bootstrap_subject_authority(&root).unwrap();
    let check = StorePlatform::subject_authority_precondition(&root).unwrap();
    let address = check.address().1;
    assert!(admin.json_delete(ns, address).is_err());
    assert!(admin
        .json_put(ns, address, &extend(&root, "injected"))
        .is_err());
    let snapshot = admin.export_store_snapshot_with_report().unwrap().0;
    assert!(snapshot.json_docs.iter().all(|d| d.namespace != ns));
    admin.import_store_snapshot_with_report(&snapshot).unwrap();
    assert_eq!(
        admin.read_subject_authority(space).unwrap().as_ref(),
        Some(&root)
    );
    let mut replace = empty_scoped_replace();
    replace.json_namespaces.push(ns.into());
    assert!(admin
        .engine
        .replace_scoped_projection(
            &replace,
            &admin.current_store_transaction_admission().unwrap()
        )
        .is_err());
    admin
        .delete_json_document_for_nonproduction_harness(ns, address)
        .unwrap();
    assert!(admin.read_subject_authority(space).is_err());
    assert!(admin
        .compare_exchange_subject_authority(None, &root)
        .is_err());
}

#[cfg(feature = "sqlite-store")]
#[test]
fn concurrent_first_mount_of_different_spaces_has_one_winner() {
    let dir = SyntheticStoreDir::create("authority-first-mount");
    let open = || {
        StorePlatform::open(
            StoreBackendConfig::sqlite(dir.0.join("root.db"), native_production_profile()).unwrap(),
        )
        .unwrap()
    };
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let stores = [open(), open()];
    let threads = stores
        .into_iter()
        .zip(["owner-a", "owner-b"])
        .map(|(store, owner)| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let root = first(owner);
                barrier.wait();
                let won = store.bootstrap_subject_authority(&root).is_ok();
                (root, won)
            })
        })
        .collect::<Vec<_>>();
    let outcomes = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect::<Vec<_>>();
    let store = open();
    let mut wins = 0;
    for (root, won) in outcomes {
        wins += usize::from(won);
        assert_eq!(
            store
                .read_subject_authority(&root.registry.memory_space_id)
                .unwrap(),
            won.then_some(root)
        );
    }
    assert_eq!(wins, 1);
}

#[test]
fn an_event_only_history_is_not_a_clean_store() {
    let admin = memory();
    admin
        .json_put("session_summary", "existing", &"old")
        .unwrap();
    assert!(admin.json_delete("session_summary", "existing").unwrap());
    assert!(admin
        .bootstrap_subject_authority(&first("owner-a"))
        .is_err());
}

#[test]
fn a_malformed_successor_cannot_replace_a_valid_root() {
    let admin = memory();
    let root = first("owner-a");
    admin.bootstrap_subject_authority(&root).unwrap();
    let mut next = extend(&root, "agent-b");
    next.digest.clear();
    assert!(admin
        .compare_exchange_subject_authority(Some(&root), &next)
        .is_err());
    assert_eq!(
        admin
            .read_subject_authority(&root.registry.memory_space_id)
            .unwrap()
            .as_ref(),
        Some(&root)
    );
}
