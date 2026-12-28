use super::*;

#[test]
fn exact_capsule_set_erasure_survives_reopen_and_retry_preserves_new_work() {
    let fixture = SqliteFixture::new();
    let (store, runtime) = fixture.open();
    write(
        WritePath::Direct,
        &store,
        &runtime,
        draft("run-a", "topic"),
        10,
    );
    let stale = runtime.continuity_capsule_set_digest().unwrap();
    write(
        WritePath::Direct,
        &store,
        &runtime,
        draft("run-b", "topic"),
        11,
    );
    assert!(runtime.erase_continuity_capsules(&stale, "clear").is_err());
    assert_eq!(all(&store).len(), 2);
    let fence = runtime.continuity_capsule_set_digest().unwrap();
    let done = runtime.erase_continuity_capsules(&fence, "clear").unwrap();
    assert_eq!(done.erased_counts.continuity_capsules, 2);
    assert!(done.planes.continuity_capsules);
    assert!(!done.planes.soul);
    assert_scope_indexes_match_owners(&store);
    drop((store, runtime));
    let (store, runtime) = fixture.open();
    assert!(all(&store).is_empty());
    write(
        WritePath::Direct,
        &store,
        &runtime,
        draft("run-c", "topic"),
        12,
    );
    let retry = runtime.erase_continuity_capsules(&fence, "clear").unwrap();
    assert!(retry.replayed);
    assert_eq!(retry.receipt, done.receipt);
    assert_eq!(all(&store)[0].run_id, "run-c");
    assert_scope_indexes_match_owners(&store);
}

struct Retirement(crate::SubjectRelationshipGraph);

impl crate::RetirementAuthority for Retirement {
    fn authorize(
        &mut self,
        actor: &crate::SubjectRef,
        target: &crate::SubjectRef,
        selection: &crate::RetiredSubjectResidueInspectRequest,
        request: Option<&crate::RetiredSubjectResidueEraseRequest>,
    ) -> Result<crate::RetirementGrant> {
        let governs = self
            .0
            .edges
            .iter()
            .find(|e| {
                e.from_subject_id == actor.subject_id
                    && e.to_subject_id == target.subject_id
                    && e.kind == crate::SubjectRelationshipKind::Governs
            })
            .unwrap()
            .clone();
        let human_relationship = self
            .0
            .edges
            .iter()
            .find(|e| {
                (e.from_subject_id == target.subject_id || e.to_subject_id == target.subject_id)
                    && e.kind != crate::SubjectRelationshipKind::Governs
            })
            .cloned();
        Ok(crate::RetirementGrant {
            approval: match request {
                Some(operation) => crate::RetirementApproval::Erase(Box::new(operation.clone())),
                None => crate::RetirementApproval::Inspect(selection.clone()),
            },
            governs,
            human_relationship,
            revision: 1,
        })
    }
    fn validate_current(
        &mut self,
        _: &crate::SubjectRef,
        _: &crate::SubjectRef,
        revision: u64,
    ) -> Result<()> {
        assert_eq!(revision, 1);
        Ok(())
    }
}

#[test]
fn retired_capsules_reused_run_and_scope_leave_replacement_intact_after_reopen() {
    let fixture = SqliteFixture::new();
    let (store, first) = fixture.open();
    write(
        WritePath::Direct,
        &store,
        &first,
        draft("same-run", "retired"),
        10,
    );
    let first_digest = first.continuity_capsule_set_digest().unwrap();
    let mut authority = Retirement(first.subject_relationship_graph().clone());
    let root = store
        .subject_authority_root(first.memory_space_id())
        .unwrap()
        .unwrap();
    let id = root.registry.active_ref(first.subject_id()).unwrap();
    let persona = root.registry.subject(first.subject_id()).unwrap().clone();
    let mut next = root.registry.clone();
    next.retire_with_relationships(&id, &authority.0).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, next)
        .unwrap();
    let mut next = retired.registry.clone();
    next.recreate_subject(&id, persona).unwrap();
    assert!(first.continuity_capsule_set_digest().is_err());
    fixture
        .handle()
        .compare_exchange_subject_registry(&retired, next)
        .unwrap();
    drop((first, store));
    let (store, current) = fixture.open();
    assert!(all(&store).is_empty());
    write(
        WritePath::Direct,
        &store,
        &current,
        draft("same-run", "active"),
        11,
    );
    let live = all(&store);
    assert_eq!(live.len(), 1);
    assert!(current
        .erase_continuity_capsules(&first_digest, "sweep")
        .is_err());
    let handle = fixture.handle();
    let governor = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("capsule-agent", "owner-default").unwrap())
        .subject_id(crate::system_governor_subject_id("owner-default"))
        .subject_relationship_graph(crate::SubjectRelationshipGraph::empty(&id.space_id))
        .scope(MemoryScope::new("local", "chat-a").unwrap())
        .store(handle.clone())
        .build()
        .unwrap();
    let query = crate::RetiredSubjectResidueInspectRequest {
        target: crate::RetiredSubjectTarget::Incarnation(id),
        planes: crate::ResidueSelection {
            continuity_capsules: true,
            ..Default::default()
        },
    };
    let preview = handle
        .inspect_retired_subject_residue(&governor, &mut authority, query.clone())
        .unwrap();
    assert_eq!(preview.counts.continuity_capsules, 1);
    let removal = crate::RetiredSubjectResidueEraseRequest {
        inspection: query.clone(),
        operation_id: "sweep".into(),
        expected_authority: preview.authority,
        expected_set_digest: preview.set_digest,
        result_incarnation: preview.result_incarnation,
        human_confirmation: None,
    };
    let done = handle
        .erase_retired_subject_residue(&governor, &mut authority, removal)
        .unwrap();
    assert_eq!(done.erased_counts.continuity_capsules, 1);
    assert_eq!(
        handle
            .inspect_retired_subject_residue(&governor, &mut authority, query)
            .unwrap()
            .counts
            .continuity_capsules,
        0
    );
    drop((handle, governor, current, store));
    let (reopened, _) = fixture.open();
    assert_same_capsules(all(&reopened), live);
    assert_scope_indexes_match_owners(&reopened);
}

#[test]
fn retired_subject_erasure_of_soul_and_continuity_capsules_commits_under_retired_scope() {
    let fixture = SqliteFixture::new();
    let (store, first) = fixture.open();
    first
        .provision_subject_soul(bm_core::memory::SubjectSoulProvisionIntentV1::Founding {
            operation_id: "founding-retired-soul".into(),
            human_actor_subject_id: crate::primary_human_subject_id("owner-default"),
            charter: Box::new(
                bm_core::memory::SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("RETIRED-SOUL-ANCHOR".into()),
                    character_tendencies: vec!["clear".into()],
                    priority_constitution: vec!["preserve safety".into()],
                    non_negotiables: vec!["no data leak".into()],
                    default_response_mode: Some("direct".into()),
                    default_initiative_posture: None,
                    default_relationship_posture: None,
                    boundary_doctrine: None,
                    truth_seeking_commitment: None,
                    self_preservation_doctrine: None,
                    repair_doctrine: None,
                    change_principle: None,
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(1_700_000_000),
        })
        .unwrap();
    write(
        WritePath::Direct,
        &store,
        &first,
        draft("soul-cap-run", "retired-with-soul"),
        10,
    );
    let mut authority = Retirement(first.subject_relationship_graph().clone());
    let root = store
        .subject_authority_root(first.memory_space_id())
        .unwrap()
        .unwrap();
    let id = root.registry.active_ref(first.subject_id()).unwrap();
    let mut next = root.registry.clone();
    next.retire_with_relationships(&id, &authority.0).unwrap();
    store
        .compare_exchange_subject_registry(&root, next)
        .unwrap();
    drop((first, store));

    let handle = fixture.handle();
    let governor = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("capsule-agent", "owner-default").unwrap())
        .subject_id(crate::system_governor_subject_id("owner-default"))
        .subject_relationship_graph(crate::SubjectRelationshipGraph::empty(&id.space_id))
        .scope(MemoryScope::new("local", "chat-a").unwrap())
        .store(handle.clone())
        .build()
        .unwrap();
    let query = crate::RetiredSubjectResidueInspectRequest {
        target: crate::RetiredSubjectTarget::Incarnation(id.clone()),
        planes: crate::ResidueSelection {
            soul: true,
            continuity_capsules: true,
            ..Default::default()
        },
    };
    let preview = handle
        .inspect_retired_subject_residue(&governor, &mut authority, query.clone())
        .unwrap();
    assert_eq!(preview.counts.continuity_capsules, 1);
    assert!(preview.counts.souls > 0);
    let removal = crate::RetiredSubjectResidueEraseRequest {
        inspection: query.clone(),
        operation_id: "sweep-soul-and-capsule".into(),
        expected_authority: preview.authority,
        expected_set_digest: preview.set_digest,
        result_incarnation: preview.result_incarnation,
        human_confirmation: Some(bm_core::memory::HumanSoulLifecycleConfirmationV1 {
            human_subject_id: crate::primary_human_subject_id("owner-default"),
            target_subject_id: id.subject_id.clone(),
            expected_generation: 1,
            action: bm_core::memory::SubjectSoulTerminalActionV1::Delete,
            reason_code: "retirement_sweep".into(),
            confirmed_at: 1_700_000_000,
            evidence_digest: "a".repeat(64),
        }),
    };
    let done = handle
        .erase_retired_subject_residue(&governor, &mut authority, removal)
        .unwrap();
    assert!(done.planes.soul && done.planes.continuity_capsules);
    assert_eq!(done.erased_counts.continuity_capsules, 1);
    assert!(done.erased_counts.souls > 0);
    let after = handle
        .inspect_retired_subject_residue(&governor, &mut authority, query)
        .unwrap();
    assert_eq!(after.counts.continuity_capsules, 0);
    assert_eq!(after.counts.souls, 0);
}
