use super::*;

fn exact(rt: &MemoryRuntime, id: &str) -> MemoryEvidenceDocumentView {
    let read = rt
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: rt.memory_space_id().into(),
            document_ids: vec![id.into()],
        })
        .unwrap();
    assert!(read.store_snapshot_consistent);
    assert_eq!(read.documents.len(), 1);
    let view = read.documents.into_iter().next().unwrap();
    assert_eq!(view.document_id, id);
    view
}

fn remove(rt: &MemoryRuntime, view: &MemoryEvidenceDocumentView) -> Result<MemoryWriteReport> {
    rt.write(MemoryWriteRequest::GovernedEvidenceDocuments {
        mutations: vec![Mutation::Delete {
            owner: GovernedOwnerRevisionRef::try_new(view.owner_ref.clone(), view.owner_revision)?,
            scope: view.scope,
        }],
    })
}

#[test]
fn evidence_same_business_id_scoped_erase_and_reopen() {
    let dir = std::env::temp_dir().join(format!("bm-evidence-{:016x}", getrandom::u64().unwrap()));
    std::fs::create_dir(&dir).unwrap();
    let cfg =
        StoreBackendConfig::sqlite(dir.join("store.db"), support::host_test_profile()).unwrap();
    let open = || support::open_memory_store(cfg.clone()).unwrap();
    let id = "evidence:same";
    let store = open();
    let a = mount(&store, false);
    a.write(sample(&a, id, 1, 12, None)).unwrap();
    let old = exact(&a, id);
    let target = retire(&store, &a);
    recreate(&store, &target);
    let b = mount(&store, false);
    b.write(sample(&b, id, 1, 23, None)).unwrap();
    let new = exact(&b, id);
    assert_eq!(old.owner_revision, new.owner_revision);
    assert_ne!(old.owner_ref, new.owner_ref);
    assert!(remove(&b, &old).is_err());
    assert_eq!(exact(&b, id), new);
    let governor = mount(&store, true);
    let query = RetiredSubjectResidueInspectRequest {
        target: RetiredSubjectTarget::Incarnation(target),
        planes: ResidueSelection {
            evidence: true,
            ..Default::default()
        },
    };
    let report = store
        .inspect_retired_subject_residue(&governor, &mut Host(true), query.clone())
        .unwrap();
    assert_eq!(report.counts.evidence, 1);
    let request = RetiredSubjectResidueEraseRequest {
        operation_id: "erase-same".into(),
        inspection: query.clone(),
        expected_set_digest: report.set_digest,
        result_incarnation: report.result_incarnation,
        expected_authority: report.authority,
        human_confirmation: None,
    };
    store
        .erase_retired_subject_residue(&governor, &mut Host(true), request)
        .unwrap();
    assert_eq!(
        store
            .inspect_retired_subject_residue(&governor, &mut Host(true), query)
            .unwrap()
            .counts,
        ResidueCounts::default()
    );
    drop((a, b, governor, store));
    assert!(MemoryStoreHandle::verify_sqlite(&cfg).unwrap().is_valid());
    let store = open();
    let b = mount(&store, false);
    assert_eq!(exact(&b, id), new);
    b.write(sample(&b, id, 2, 24, None)).unwrap();
    assert!(remove(&b, &new).is_err());
    remove(&b, &exact(&b, id)).unwrap();
    drop((b, store));
    assert!(MemoryStoreHandle::verify_sqlite(&cfg).unwrap().is_valid());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn evidence_shared_and_recreated_private_names_never_shadow_each_other() {
    let store = support::empty_store_platform(support::host_test_profile());
    let first = mount(&store, false);
    let target = retire(&store, &first);
    recreate(&store, &target);
    let rt = mount(&store, false);
    let governor = mount(&store, true);
    let shared = |name: &str| {
        let mut req = sample(&governor, name, 1, 42, None);
        let MemoryWriteRequest::GovernedEvidenceDocuments { mutations } = &mut req else {
            unreachable!()
        };
        let Mutation::Upsert { draft } = &mut mutations[0] else {
            unreachable!()
        };
        draft.scope = EvidenceDocumentScope::SpaceShared;
        draft.privacy = MemoryPrivacyClass::PublicRuntime;
        req
    };
    let shared_name = "sensor:shared";
    governor.write(shared(shared_name)).unwrap();
    let common = exact(&rt, shared_name);
    assert_eq!(common.scope, EvidenceDocumentScope::SpaceShared);
    assert!(rt.write(sample(&rt, shared_name, 1, 77, None)).is_err());
    assert_eq!(exact(&rt, shared_name), common);
    let name = "sensor:private";
    rt.write(sample(&rt, name, 1, 19, None)).unwrap();
    let private = exact(&rt, name);
    assert!(governor.write(shared(name)).is_err());
    assert_eq!(exact(&rt, name), private);
    assert!(rt
        .write(sample(&rt, &private.owner_ref.owner_id, 1, 20, None))
        .is_err());
    let local = format!("local:{}:path:sample.md#p0000", "a".repeat(64));
    assert!(rt.write(sample(&rt, &local, 1, 19, None)).is_err());
}
