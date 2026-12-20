use super::*;
use bm_sdk::{LongTermMemoryQuery, MemoryLongTermListRequest};
use MemorySubjectVisibilityPolicy::*;

fn renew(store: &MemoryStoreHandle, agent: &str) -> SubjectRegistry {
    let name = default_agent_subject_id(agent);
    let root = store
        .subject_authority_root(&registry().memory_space_id)
        .unwrap()
        .unwrap();
    let mut next = root.registry.clone();
    let prior = next.active_ref(&name).unwrap();
    let mut row = next.subject(&name).unwrap().clone();
    row.lifecycle_state = bm_sdk::SubjectLifecycleState::Retired;
    next.upsert_subject(row).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, next)
        .unwrap();
    let mut next = retired.registry.clone();
    next.recreate_subject(&prior, SubjectDescriptor::agent_persona(name, "renewed"))
        .unwrap();
    store
        .compare_exchange_subject_registry(&retired, next)
        .unwrap()
        .registry
}

fn fact(topic: &str, policy: MemorySubjectVisibilityPolicy) -> MemoryWriteRequest {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: topic.into(),
    };
    MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: topic.into(),
            authority: MemoryEvidenceAuthority::UserAsserted,
            target: target.clone(),
            long_term_subject_visibility: Some(policy),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::Text {
                topic: topic.into(),
                body: format!("Private project {topic}"),
                keywords: vec!["project".into()],
            },
            evidence_refs: vec!["operator:measurement".into()],
            canonical_entities: vec![],
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::RuntimeGate,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "record measurement".into(),
            }),
            governed_evidence_refs: vec![],
        }],
    }
}

fn records(rt: &MemoryRuntime) -> Vec<bm_sdk::LongTermMemoryEntry> {
    rt.list_long_term_memory(MemoryLongTermListRequest {
        query: LongTermMemoryQuery::default(),
        cursor: None,
        limit: 20,
        view: MemoryLongTermControlView::HostUi,
    })
    .unwrap()
    .records
    .into_iter()
    .map(|r| r.record)
    .collect()
}

fn change(
    target: &bm_sdk::LongTermMemoryEntry,
    policy: MemorySubjectVisibilityPolicy,
) -> MemoryLongTermMutationRequest {
    MemoryLongTermMutationRequest {
        operation: MemoryLongTermMutation::ChangeScope {
            target: MemoryLongTermTarget::RecordId(target.id.clone()),
            source_scope: target.source_scope,
            subject_visibility: policy,
        },
        reason: "narrow publication".into(),
        dry_run: false,
        mode_input: Default::default(),
    }
}

#[test]
fn logical_deny_survives_change_scope_but_new_grants_expire_on_the_next_rebuild() {
    let store = support::empty_store_platform(support::host_test_profile());
    let old = runtime(store.clone(), registry(), "agent-b");
    let id = default_agent_subject_id("agent-a");
    let deny = HiddenFromSubjects(vec![id.clone()]);
    old.write(fact("restricted", deny.clone())).unwrap();
    old.write(fact("broadcast", AllSubjects)).unwrap();
    old.write(fact("first", OnlySubjects(vec![id.clone()])))
        .unwrap();
    let next = renew(&store, "agent-a");
    let bound = next.active_ref(&id).unwrap().owner_component();
    let writer = runtime(store.clone(), next.clone(), "agent-b");
    let second = runtime(store.clone(), next, "agent-a");
    assert_eq!(
        OnlySubjects(vec![id.clone()])
            .decision_for_runtime(second.subject_registry(), second.scoped_runtime())
            .unwrap(),
        bm_core::memory::MemorySubjectVisibilityDecision::Denied
    );
    let forbidden = records(&writer)
        .into_iter()
        .find(|r| r.topic == "restricted")
        .unwrap();
    let public = records(&writer)
        .into_iter()
        .find(|r| r.topic == "broadcast")
        .unwrap();
    for name in [bound.clone(), id.clone()] {
        if let Ok(rep) =
            writer.mutate_long_term_memory(change(&forbidden, OnlySubjects(vec![name])))
        {
            assert!(!rep.accepted);
        }
        assert_eq!(records(&second).len(), 1);
    }
    assert!(!OnlySubjects(vec![bound.clone()]).is_narrowing_of(&deny));
    assert!(deny.intersection(&OnlySubjects(vec![bound])).is_none());
    let approved = writer
        .mutate_long_term_memory(change(&public, OnlySubjects(vec![id.clone()])))
        .unwrap();
    assert!(approved.accepted);
    assert_eq!(records(&second)[0].topic, "broadcast");
    writer
        .write(fact("second", OnlySubjects(vec![id])))
        .unwrap();
    assert_eq!(records(&second).len(), 2);
    let third = runtime(store.clone(), renew(&store, "agent-a"), "agent-a");
    assert!(records(&third).is_empty());
}

#[test]
fn public_private_scope_checks_both_instances_and_relationship_before_binding() {
    let store = support::empty_store_platform(support::host_test_profile());
    let first = runtime(store.clone(), registry(), "agent-a");
    let private = |rt: &MemoryRuntime| {
        MemorySubjectVisibilityPolicy::private_for(rt.subject_registry(), rt.scoped_runtime())
            .unwrap()
    };
    let stale = private(&first);
    first.write(fact("private", stale.clone())).unwrap();
    let second = runtime(store.clone(), renew(&store, "agent-a"), "agent-a");
    assert!(records(&second).is_empty());
    assert!(second.write(fact("private", stale)).is_err());
    let mut foreign = second.scoped_runtime().clone();
    foreign.actor_subject_id = default_agent_subject_id("agent-b");
    let other =
        MemorySubjectVisibilityPolicy::private_for(second.subject_registry(), &foreign).unwrap();
    assert!(second.write(fact("private", other)).is_err());
    let mut relationship = second.scoped_runtime().clone();
    relationship.relationship_scope = Some(bm_core::memory::RelationshipScope {
        channel: "sdk.direct".into(),
        relationship_id: "different".into(),
        conversation_id: None,
    });
    let other =
        MemorySubjectVisibilityPolicy::private_for(second.subject_registry(), &relationship)
            .unwrap();
    assert!(second.write(fact("private", other)).is_err());
    second.write(fact("private", private(&second))).unwrap();
    let rows = records(&second);
    assert_eq!(rows.len(), 1);
    let policy = private(&second);
    let scope = policy.private_scope().unwrap();
    let prior_grant = OnlySubjects(vec![second.subject_id().to_owned()]);
    assert!(!scope.permits_fact_audience(&prior_grant));
    assert!(policy.intersection(&prior_grant).is_none());
    let current_grant = OnlySubjects(vec![scope.mounted().owner_component()]);
    assert!(scope.permits_fact_audience(&current_grant));
    assert_eq!(policy.intersection(&current_grant), Some(policy.clone()));
    assert_eq!(
        scope
            .fact_id(LongTermMemoryKind::Fact, "private")
            .as_deref(),
        Some(rows[0].id.as_str())
    );
    assert_eq!(
        rows[0]
            .subject_visibility
            .decision_for_runtime(second.subject_registry(), second.scoped_runtime())
            .unwrap(),
        bm_core::memory::MemorySubjectVisibilityDecision::Allowed
    );
    assert_eq!(
        rows[0]
            .subject_visibility
            .private_scope()
            .unwrap()
            .mounted()
            .incarnation,
        2
    );
    let delete =
        |scope: bm_core::memory::PrivateFactScope| MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![],
                deletes: vec![bm_sdk::LongTermMemorySlot {
                    kind: LongTermMemoryKind::Fact,
                    topic: "deletable".into(),
                    scope: Some(Box::new(scope)),
                }],
                skill_writes: vec![],
            },
        };
    second.write(fact("deletable", private(&second))).unwrap();
    assert!(second
        .write(delete(private(&first).private_scope().unwrap().clone()))
        .is_err());
    assert_eq!(records(&second).len(), 2);
    assert_eq!(second.write(delete(scope.clone())).unwrap().changed, 1);
    assert_eq!(records(&second)[0].topic, "private");
    let third = runtime(store.clone(), renew(&store, "agent-a"), "agent-a");
    assert!(records(&third).is_empty());
}
