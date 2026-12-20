use bm_core::memory::{
    authorization::{DenyReason, LearningControls, SubjectAuthorityRoot},
    SubjectDescriptor, SubjectLifecycleState, SubjectRegistry, SubjectScopedRuntime,
};
use sha2::{Digest, Sha256};

fn registry() -> SubjectRegistry {
    SubjectRegistry::single_agent_default("owner", "agent").unwrap()
}

fn root() -> SubjectAuthorityRoot {
    SubjectAuthorityRoot::new(registry(), 17).unwrap()
}

fn with_state(
    registry: &SubjectRegistry,
    id: &str,
    state: SubjectLifecycleState,
) -> SubjectRegistry {
    let mut changed = registry.clone();
    let mut row = changed.subject(id).unwrap().clone();
    row.lifecycle_state = state;
    changed.upsert_subject(row).unwrap();
    changed
}

// Independent wire computation also exercises the compact serializer's field order and escaping.
fn hash(root: &SubjectAuthorityRoot) -> String {
    let data = serde_json::to_vec(&(
        "bm/subject-authority-root/1",
        root.store_incarnation,
        root.revision,
        &root.registry,
    ))
    .unwrap();
    format!("{:x}", Sha256::digest(data))
}

#[test]
fn root_commits_to_complete_registry_and_strict_store_identity() {
    let mut rows = registry();
    rows.subjects[0]
        .metadata
        .insert("label".into(), "中文\n\"note\"".into());
    let current = SubjectAuthorityRoot::new(rows, 17).unwrap();
    current.validate_initial().unwrap();
    let stamp = current.read_stamp();
    stamp.validate().unwrap();
    assert_eq!(stamp.authority_digest, hash(&current));
    assert_eq!(stamp.authority_revision, 1);
    assert_eq!(stamp.store_incarnation, 17);
    assert_eq!(stamp.space_id, current.registry.memory_space_id);
    let encoded = serde_json::to_vec(&current).unwrap();
    let decoded: SubjectAuthorityRoot = serde_json::from_slice(&encoded).unwrap();
    decoded.validate().unwrap();
    assert_eq!(decoded, current);
    assert!(SubjectAuthorityRoot::new(registry(), 0).is_err());
    assert!(SubjectAuthorityRoot::new(SubjectRegistry::empty("space"), 17).is_err());
    let mut wire = serde_json::to_value(&current).unwrap();
    wire["registry"]["subjects"][0]["extra_permission"] = true.into();
    assert!(serde_json::from_value::<SubjectAuthorityRoot>(wire).is_err());
    for index in 0..5 {
        let mut tampered = current.clone();
        match index {
            0 => tampered.revision += 1,
            1 => tampered.store_incarnation += 1,
            2 => tampered.registry.subjects[0].learning_controls.run_idle = false,
            3 => tampered.registry.subjects[0].metadata.clear(),
            _ => tampered.digest.clear(),
        }
        assert!(tampered.validate().is_err());
        assert!(tampered.next(registry()).is_err());
    }
}

#[test]
fn incremental_membership_restrictions_and_reactivation_advance_stamp_once() {
    let initial = root();
    assert!(initial.next(initial.registry.clone()).is_err());
    let mut rows = initial.registry.clone();
    rows.upsert_subject(SubjectDescriptor::agent_persona("new-agent", "Agent"))
        .unwrap();
    let added = initial.next(rows).unwrap();
    initial.validate_successor(&added).unwrap();
    assert!(added.validate_initial().is_err());
    let mut changed = added.registry.clone();
    let mut row = changed.subject("new-agent").unwrap().clone();
    row.learning_controls.learn_facts = false;
    changed.upsert_subject(row.clone()).unwrap();
    let restricted = added.next(changed).unwrap();
    let suspended = restricted
        .next(with_state(
            &restricted.registry,
            "new-agent",
            SubjectLifecycleState::Suspended,
        ))
        .unwrap();
    assert_eq!(
        suspended.registry.learning_controls("new-agent"),
        LearningControls::DISABLED
    );
    let restored = suspended.next(restricted.registry.clone()).unwrap();
    assert_eq!(
        restored.registry.learning_controls("new-agent"),
        row.learning_controls
    );
    assert_ne!(restored.read_stamp(), restricted.read_stamp());
    for (before, after) in [
        (&added, &restricted),
        (&restricted, &suspended),
        (&suspended, &restored),
    ] {
        before.validate_successor(after).unwrap();
        assert_eq!(after.revision, before.revision + 1);
        assert_ne!(before.digest, after.digest);
        assert!(after.validate_successor(before).is_err());
    }
    assert!(initial.validate_successor(&restricted).is_err());
    assert!(added.next(initial.registry.clone()).is_err());
    let foreign = SubjectAuthorityRoot::new(registry(), 18)
        .unwrap()
        .next(added.registry.clone())
        .unwrap();
    assert!(initial.validate_successor(&foreign).is_err());
    let mut another_space = added.registry.clone();
    another_space.memory_space_id = "elsewhere".into();
    assert!(initial.next(another_space).is_err());
    let mut exhausted = initial;
    exhausted.revision = u64::MAX;
    exhausted.digest = hash(&exhausted);
    exhausted.validate().unwrap();
    assert_eq!(
        exhausted.next(added.registry),
        Err(DenyReason::InvalidTransition)
    );
}

#[test]
fn retirement_floor_survives_recreation_and_cannot_be_removed_or_skipped() {
    let first = root();
    let agent = first.registry.default_agent().unwrap().clone();
    let id = &agent.subject_id;
    let old = first.registry.active_ref(id).unwrap();
    let retired = first
        .next(with_state(
            &first.registry,
            id,
            SubjectLifecycleState::Retired,
        ))
        .unwrap();
    first.validate_successor(&retired).unwrap();
    assert!(retired.next(first.registry.clone()).is_err());
    let mut rows = retired.registry.clone();
    let second_ref = rows.recreate_subject(&old, agent.clone()).unwrap();
    assert!(SubjectAuthorityRoot::new(rows.clone(), 17).is_err());
    assert!(first.next(rows.clone()).is_err());
    let second = retired.next(rows).unwrap();
    retired.validate_successor(&second).unwrap();
    let mut rebound = second.registry.clone();
    rebound
        .subjects
        .iter_mut()
        .find(|r| &r.subject_id == id)
        .unwrap()
        .soul_binding = agent.soul_binding.clone();
    assert!(retired.next(rebound).is_err());
    assert!(second.next(first.registry.clone()).is_err());
    assert!(second.next(retired.registry.clone()).is_err());
    let mut removed = registry();
    removed.subjects.retain(|r| &r.subject_id != id);
    assert!(removed.validate_contract().accepted);
    assert!(second.next(removed).is_err());
    let mut third = with_state(&second.registry, id, SubjectLifecycleState::Retired);
    third.recreate_subject(&second_ref, agent.clone()).unwrap();
    assert!(retired.next(third.clone()).is_err());
    assert!(second.next(third).is_err());
}

#[test]
fn ordinary_runtime_needs_both_actor_and_mounted_subject_active() {
    let registry = registry();
    let mut scope = SubjectScopedRuntime::single_agent_default("owner", "agent", None).unwrap();
    scope.actor_subject_id = registry.primary_human_user().unwrap().subject_id.clone();
    assert!(scope.validate_against_registry(&registry).accepted);
    for id in [&scope.actor_subject_id, &scope.mounted_subject_id] {
        for state in [
            SubjectLifecycleState::Suspended,
            SubjectLifecycleState::Migrating,
            SubjectLifecycleState::Retired,
        ] {
            let changed = with_state(&registry, id, state);
            assert!(!scope.validate_against_registry(&changed).accepted);
        }
    }
}

#[test]
fn historical_soul_binding_is_immutable_through_recreation_and_restore() {
    let mut registry = registry();
    let mut first = registry.default_agent().unwrap().clone();
    first.soul_binding.as_mut().unwrap().soul_id = "custom:initial".into();
    registry.upsert_subject(first.clone()).unwrap();
    let root = SubjectAuthorityRoot::new(registry, 71).unwrap();
    let id = &first.subject_id;
    let original = root.registry.active_ref(id).unwrap();
    let retired = root
        .next(with_state(
            &root.registry,
            id,
            SubjectLifecycleState::Retired,
        ))
        .unwrap();
    let mut next = retired.registry.clone();
    let fresh = next.recreate_subject(&original, first.clone()).unwrap();
    assert_ne!(original.storage_subject_id(), fresh.storage_subject_id());
    let recreated = retired.next(next).unwrap();
    let restored = recreated.for_new_store(72).unwrap();
    assert_eq!(restored.registry.retired_through(id), 1);
    assert_eq!(
        restored.registry.retired_soul_id(&original).unwrap(),
        Some("custom:initial")
    );
    assert!(restored.registry.retired_soul_id(&fresh).is_err());
    let mut tampered = serde_json::to_value(&restored.registry).unwrap();
    tampered["retired"][id][0]["soul_id"] = "substituted".into();
    assert!(restored
        .next(serde_json::from_value(tampered).unwrap())
        .is_err());
}

#[test]
fn retirement_requires_a_prior_registered_instance() {
    let initial = root();
    let rows = &initial.registry;
    let retired = with_state(
        rows,
        &rows.subjects[0].subject_id,
        SubjectLifecycleState::Retired,
    );
    assert!(SubjectAuthorityRoot::new(retired, 17).is_err());
    let mut extended = rows.clone();
    extended
        .upsert_subject(SubjectDescriptor::agent_persona("added", "added"))
        .unwrap();
    let planted = with_state(&extended, "added", SubjectLifecycleState::Retired);
    assert!(initial.next(planted).is_err());
}
