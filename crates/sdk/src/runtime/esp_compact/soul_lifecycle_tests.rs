//! Unit tests for `H-03` & `H-05` (`NV-13`): subject-prefixed ESP private keys,
//! dual-subject destructive authorization, physical Flash erasure across multiple
//! `FactPartition`s & subjects, and durable `NS_MOR` receipt idempotency.

use std::sync::Arc;

use bm_core::memory::{
    default_agent_subject_id, default_memory_space_id, primary_human_subject_id,
    system_governor_subject_id, HumanSoulLifecycleConfirmationV1, MemoryMutationOperationKind,
    PrivateFactScope, PrivateGardenDoc, RelationshipAccessConstraintV1,
    RelationshipDisclosureCeilingV1, RelationshipScope, RelationshipSourceClausesV1,
    RelationshipSourceControlAuthorityV1, RelationshipSourceControlErrorKeyV1,
    RelationshipSourceControlIntentActionV1, RelationshipSourceControlIntentV1,
    RelationshipSourceControlOutcomeV1, RelationshipSourceExpectedStateV1,
    RelationshipSourceReadRequestV1, RelationshipSourceReadSelectorV1, SubjectDescriptor,
    SubjectKind, SubjectLifecycleState, SubjectRegistry, SubjectRelationshipEdge,
    SubjectRelationshipGraph, SubjectRelationshipKind, SubjectScopedRuntime,
    SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1, SubjectSoulLifecycleActionV1,
    SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulLifecycleStateV1,
    SubjectSoulMutationOutcomeV1, SubjectSoulProvisionIntentV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulTerminalActionV1,
    SubjectVisibility,
};
use serde_json::json;

use crate::ops::RelationshipSourceSdkOperation;
use crate::runtime::esp_compact::long_term_skill_ops::FactPartition;
use crate::runtime::esp_compact::soul_lifecycle::NS_SOUL_OP;
use crate::runtime::esp_compact::soul_lineage::{
    inward_key, private_garden_key, rel_key, soul_subject_prefix,
};
use crate::runtime::esp_compact::soul_ops::{
    bare_hex_sha256, NS_PG_DOC, NS_REL_SRC, NS_SOUL_INWARD, NS_SOUL_REL,
};
use crate::runtime::esp_compact::soul_relationship::NS_REL_OP;
use crate::runtime::esp_compact::store::{CompactEspStore, CompactMutation};
use crate::runtime::esp_compact::MemoryRuntime;
use crate::runtime::MemoryClock;
use crate::{MemoryIdentity, MemoryScope, MemoryStoreHandle, ProfileId, StoreBackendConfig};

pub(super) fn test_esp_profile() -> ProfileId {
    #[cfg(feature = "profile-esp-embedded-sdk")]
    {
        ProfileId::EspEmbeddedSdk
    }
    #[cfg(feature = "profile-esp-standalone-memory")]
    {
        ProfileId::EspStandaloneMemory
    }
}

fn assert_priv(rt: &MemoryRuntime, pref_a: &str, pref_b: &str, exp_a: usize, exp_b: usize) {
    for ns in [NS_PG_DOC, NS_SOUL_REL, NS_SOUL_INWARD] {
        assert_eq!(
            rt.config.store.list_keys_prefix(ns, pref_a).unwrap().len(),
            exp_a
        );
        assert_eq!(
            rt.config.store.list_keys_prefix(ns, pref_b).unwrap().len(),
            exp_b
        );
    }
}

pub(super) fn dest_auth(
    gov: &str,
    human: &str,
    target: &str,
    gen: u64,
    action: SubjectSoulTerminalActionV1,
    reason: &str,
) -> SubjectSoulLifecycleAuthorityV1 {
    SubjectSoulLifecycleAuthorityV1::Destructive {
        system_actor_subject_id: gov.into(),
        human_confirmation: HumanSoulLifecycleConfirmationV1 {
            human_subject_id: human.into(),
            target_subject_id: target.into(),
            expected_generation: gen,
            action,
            reason_code: reason.into(),
            confirmed_at: 1_800_000_000,
            evidence_digest: "a".repeat(64),
        },
    }
}

struct FixedClock(u64);
impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

pub(super) fn founding_charter(name: &str) -> SubjectSoulFoundingCharterSeedV1 {
    SubjectSoulFoundingCharterSeedV1 {
        identity_anchor: Some(format!("I am {name}, an embedded companion.")),
        non_negotiables: vec!["honesty".into(), "never fabricate memory".into()],
        boundary_doctrine: Some("respect explicit boundaries".into()),
        ..Default::default()
    }
    .canonicalize()
    .unwrap()
}

fn rel_clauses(repair: &str) -> RelationshipSourceClausesV1 {
    RelationshipSourceClausesV1 {
        disclosure_ceiling: RelationshipDisclosureCeilingV1::GovernedSummary,
        access_constraints: vec![
            RelationshipAccessConstraintV1::NoPrivateRaw,
            RelationshipAccessConstraintV1::GovernedDisclosureOnly,
        ],
        truth_commitments: vec!["state uncertainty".into()],
        mutual_boundary_commitments: vec!["respect explicit refusal".into()],
        repair_commitments: vec![repair.into()],
    }
}

pub(super) fn two_subject_registry(
    space: &str,
    owner: &str,
) -> (SubjectRegistry, SubjectRelationshipGraph) {
    let gov = system_governor_subject_id(owner);
    let human_a = primary_human_subject_id(owner);
    let human_b = format!("subject:human:{owner}:guest");
    let human_unlinked = format!("subject:human:{owner}:stranger");
    let human_retired = format!("subject:human:{owner}:retired");
    let agent_a = default_agent_subject_id("agent-alpha");
    let agent_b = default_agent_subject_id("agent-beta");

    let mut reg = SubjectRegistry::empty(space);
    reg.subjects.push(SubjectDescriptor::new(
        &gov,
        SubjectKind::SystemGovernor,
        "Governor",
        SubjectVisibility::Visible,
    ));
    reg.subjects.push(SubjectDescriptor::new(
        &human_a,
        SubjectKind::HumanUser,
        "Owner A",
        SubjectVisibility::Visible,
    ));
    reg.subjects.push(SubjectDescriptor::new(
        &human_b,
        SubjectKind::HumanUser,
        "User B",
        SubjectVisibility::Visible,
    ));
    reg.subjects.push(SubjectDescriptor::new(
        &human_unlinked,
        SubjectKind::HumanUser,
        "Stranger",
        SubjectVisibility::Visible,
    ));
    let mut suspended = SubjectDescriptor::new(
        &human_retired,
        SubjectKind::HumanUser,
        "Suspended",
        SubjectVisibility::Visible,
    );
    suspended.lifecycle_state = SubjectLifecycleState::Suspended;
    reg.subjects.push(suspended);
    reg.subjects
        .push(SubjectDescriptor::agent_persona(&agent_a, "Alpha"));
    reg.subjects
        .push(SubjectDescriptor::agent_persona(&agent_b, "Beta"));

    let mut graph = SubjectRelationshipGraph::empty(space);
    for agent in [&agent_a, &agent_b] {
        graph.edges.push(SubjectRelationshipEdge::new(
            &gov,
            agent,
            SubjectRelationshipKind::Governs,
        ));
        let mut human_a_edge = SubjectRelationshipEdge::new(
            &human_a,
            agent,
            SubjectRelationshipKind::CollaboratesWith,
        );
        if *agent == agent_a {
            human_a_edge.relationship_id = Some("rel-alpha-human".into());
        }
        graph.edges.push(human_a_edge);
        graph.edges.push(SubjectRelationshipEdge::new(
            &human_b,
            agent,
            SubjectRelationshipKind::CollaboratesWith,
        ));
        graph.edges.push(SubjectRelationshipEdge::new(
            &human_retired,
            agent,
            SubjectRelationshipKind::CollaboratesWith,
        ));
    }
    (reg, graph)
}

pub(super) fn build_rt(
    store: MemoryStoreHandle,
    agent_id: &str,
    owner: &str,
    actor: &str,
    reg: SubjectRegistry,
    graph: SubjectRelationshipGraph,
    now: u64,
) -> MemoryRuntime {
    let agent = default_agent_subject_id(agent_id);
    let mut scoped = SubjectScopedRuntime::single_agent_default(owner, agent_id, None).unwrap();
    scoped.memory_space_id = reg.memory_space_id.clone();
    scoped.mounted_subject_id = agent.clone();
    scoped.actor_subject_id = actor.into();
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent_id, owner).unwrap())
        .scope(MemoryScope::new("esp.direct", "chat-1").unwrap())
        .subject_id(agent)
        .scoped_runtime(scoped)
        .subject_registry(reg)
        .subject_relationship_graph(graph)
        .clock(Arc::new(FixedClock(now)))
        .store(store)
        .build()
        .unwrap()
}

pub(super) fn exact_expected(rt: &MemoryRuntime, target: &str) -> SubjectSoulExpectedStateV1 {
    let bm_core::memory::SubjectSoulReadOutcomeV1::Verified { view } = rt
        .read_subject_soul(SubjectSoulReadRequestV1 {
            target_subject_id: target.into(),
            selector: SubjectSoulReadSelectorV1::Current,
            view: SubjectSoulReadViewV1::OperatorSafe,
        })
        .unwrap()
    else {
        panic!("expected Verified soul state");
    };
    SubjectSoulExpectedStateV1::Exact {
        generation: view.generation,
        revision: view.revision,
        lifecycle_state: view.state,
        head_digest: view.head_digest,
        manifest_digest: view.manifest_digest,
    }
}

pub(super) fn seed_private_records(
    rt: &MemoryRuntime,
    partition: &FactPartition,
    soul_id: &str,
    tag: &str,
) -> (String, String, String) {
    let pg_k = private_garden_key(partition, soul_id, &format!("notes/{tag}.md"));
    let rel_k = rel_key(partition, &format!("rel-{tag}"));
    let inw_k = inward_key(partition);
    let doc = PrivateGardenDoc {
        path: format!("notes/{tag}.md"),
        content: format!("secret-garden-{tag}"),
        updated_at: 100,
        revision: 1,
    };
    let records = vec![
        CompactEspStore::put_json_serialized(NS_PG_DOC, &pg_k, &doc).unwrap(),
        CompactEspStore::put_json_serialized(NS_SOUL_REL, &rel_k, &json!({"tag": tag})).unwrap(),
        CompactEspStore::put_json_serialized(NS_SOUL_INWARD, &inw_k, &json!({"tag": tag})).unwrap(),
    ];
    rt.config
        .store
        .commit_records(&format!("seed-{tag}"), records, Vec::new())
        .unwrap();
    (pg_k, rel_k, inw_k)
}

#[test]
fn nv13_golden_subject_prefixed_keys_and_multi_partition_prefix_sharing() {
    let space = "space-esp";
    let subj_a = "subject:agent:alpha";
    let subj_b = "subject:agent:beta";
    let prefix_a = soul_subject_prefix(space, subj_a);
    let prefix_b = soul_subject_prefix(space, subj_b);
    assert_eq!(prefix_a, "s:93b24385ae47ac47:");
    assert_eq!(prefix_a.len(), 19);
    assert_ne!(prefix_a, prefix_b);

    let (reg, _) = two_subject_registry(space, "owner-1");
    let agent_a = default_agent_subject_id("agent-alpha");
    let human_a = primary_human_subject_id("owner-1");
    let human_b = "subject:human:owner-1:guest";
    let mut rt1 =
        SubjectScopedRuntime::single_agent_default("owner-1", "agent-alpha", None).unwrap();
    rt1.memory_space_id = space.into();
    rt1.mounted_subject_id = agent_a.clone();
    rt1.actor_subject_id = human_a;
    let p1 = FactPartition::new(PrivateFactScope::resolve(&reg, &rt1).unwrap()).unwrap();
    let mut rt2 = rt1;
    rt2.actor_subject_id = human_b.into();
    rt2.relationship_scope = Some(RelationshipScope {
        relationship_id: "rel-second".into(),
        channel: "esp.direct".into(),
        conversation_id: Some("chat-2".into()),
    });
    let p2 = FactPartition::new(PrivateFactScope::resolve(&reg, &rt2).unwrap()).unwrap();
    assert_ne!(p1.digest(), p2.digest());

    let pref_alpha = soul_subject_prefix(space, &agent_a);
    for k in [
        inward_key(&p1),
        inward_key(&p2),
        rel_key(&p1, "r1"),
        rel_key(&p2, "r2"),
        private_garden_key(&p1, "soul-alpha", "a.md"),
        private_garden_key(&p2, "soul-alpha", "a.md"),
    ] {
        assert!(
            k.starts_with(&pref_alpha),
            "key {k} must share subject prefix"
        );
        assert_eq!(k.len(), 44, "key {k} must be fixed 44 bytes");
    }
    assert_ne!(inward_key(&p1), inward_key(&p2));
}

#[test]
fn nv13_esp_destructive_auth_physical_erasure_and_mor_idempotency() {
    let owner = "owner-nv13";
    let space = default_memory_space_id(owner);
    let (reg, graph) = two_subject_registry(&space, owner);
    let gov = system_governor_subject_id(owner);
    let human_a = primary_human_subject_id(owner);
    let human_b = format!("subject:human:{owner}:guest");
    let human_unlinked = format!("subject:human:{owner}:stranger");
    let human_retired = format!("subject:human:{owner}:retired");
    let agent_a = default_agent_subject_id("agent-alpha");
    let agent_b = default_agent_subject_id("agent-beta");

    let store = MemoryStoreHandle::open(StoreBackendConfig::in_memory(test_esp_profile()).unwrap())
        .unwrap();
    let rt_a = build_rt(
        store.clone(),
        "agent-alpha",
        owner,
        &human_a,
        reg.clone(),
        graph.clone(),
        1_800_000_000,
    );
    let rt_a_p2 = build_rt(
        store.clone(),
        "agent-alpha",
        owner,
        &human_b,
        reg.clone(),
        graph.clone(),
        1_800_000_000,
    );
    let rt_b = build_rt(
        store,
        "agent-beta",
        owner,
        &human_a,
        reg,
        graph,
        1_800_000_000,
    );

    rt_a.provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
        operation_id: "op-seed-a".into(),
        human_actor_subject_id: human_a.clone(),
        charter: Box::new(founding_charter("Alpha")),
        source_asserted_at: Some(1_800_000_000),
    })
    .unwrap();
    rt_b.provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
        operation_id: "op-seed-b".into(),
        human_actor_subject_id: human_a.clone(),
        charter: Box::new(founding_charter("Beta")),
        source_asserted_at: Some(1_800_000_000),
    })
    .unwrap();

    // Seed two distinct FactPartitions for Alpha and one for sibling Beta.
    seed_private_records(&rt_a, &rt_a.config.fact_partition, "soul-alpha", "alpha-p1");
    seed_private_records(
        &rt_a,
        &rt_a_p2.config.fact_partition,
        "soul-alpha",
        "alpha-p2",
    );
    seed_private_records(&rt_b, &rt_b.config.fact_partition, "soul-beta", "beta-p1");

    let pref_a = soul_subject_prefix(&space, &agent_a);
    let pref_b = soul_subject_prefix(&space, &agent_b);
    assert_priv(&rt_a, &pref_a, &pref_b, 2, 1);

    // 1. Unauthorized Destructive attempts MUST all be rejected with AuthorityDenied.
    let exp1 = exact_expected(&rt_a, &agent_a);
    let bad_cases = [
        dest_auth(
            &human_a,
            &human_a,
            &agent_a,
            1,
            SubjectSoulTerminalActionV1::Reset,
            "bad_auth",
        ),
        dest_auth(
            &gov,
            &human_unlinked,
            &agent_a,
            1,
            SubjectSoulTerminalActionV1::Reset,
            "bad_auth",
        ),
        dest_auth(
            &gov,
            &human_retired,
            &agent_a,
            1,
            SubjectSoulTerminalActionV1::Reset,
            "bad_auth",
        ),
        SubjectSoulLifecycleAuthorityV1::Maintenance {
            system_actor_subject_id: gov.clone(),
        },
    ];
    for (idx, bad_auth) in bad_cases.into_iter().enumerate() {
        let err = rt_a
            .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
                operation_id: format!("op-bad-dest-{idx}"),
                target_subject_id: agent_a.clone(),
                expected_state: exp1.clone(),
                authority: bad_auth,
                action: SubjectSoulLifecycleActionV1::Reset {
                    reason_code: "bad_auth".into(),
                },
            })
            .unwrap_err();
        assert_eq!(err.key, SubjectSoulLifecycleErrorKey::AuthorityDenied);
    }

    // 2. Authorized Reset erases ALL Alpha private records across both FactPartitions, keeps Beta intact, persists NS_MOR.
    let reset_req = SubjectSoulLifecycleMutationRequestV1 {
        operation_id: "op-reset-a-1".into(),
        target_subject_id: agent_a.clone(),
        expected_state: exp1,
        authority: dest_auth(
            &gov,
            &human_a,
            &agent_a,
            1,
            SubjectSoulTerminalActionV1::Reset,
            "clean_reset",
        ),
        action: SubjectSoulLifecycleActionV1::Reset {
            reason_code: "clean_reset".into(),
        },
    };
    let reset_rep = rt_a.mutate_subject_soul(reset_req.clone()).unwrap();
    assert!(!reset_rep.replayed);
    assert_eq!(reset_rep.outcome, SubjectSoulMutationOutcomeV1::Committed);
    let receipt_ref = reset_rep.durable_receipt_ref.as_deref().unwrap();
    assert!(!receipt_ref.starts_with("mor:"));
    let mor_id = rt_a
        .mounted_operation_identity(
            "op-reset-a-1",
            &agent_a,
            &gov,
            MemoryMutationOperationKind::SoulReset,
        )
        .unwrap();
    assert_eq!(receipt_ref, mor_id.storage_key());
    assert!(rt_a
        .config
        .store
        .read_mor_receipt(&mor_id)
        .unwrap()
        .is_some());
    assert!(rt_a
        .config
        .store
        .get_raw(NS_SOUL_OP, receipt_ref)
        .unwrap()
        .is_some());
    assert_priv(&rt_a, &pref_a, &pref_b, 0, 1);

    // Identical retry -> replayed: true; same operation_id + different intent -> OperationConflict.
    let reset_replay = rt_a.mutate_subject_soul(reset_req.clone()).unwrap();
    assert!(reset_replay.replayed);
    assert_eq!(reset_replay.outcome, SubjectSoulMutationOutcomeV1::Replayed);
    assert_eq!(reset_replay.generation, reset_rep.generation);
    let mut bad_retry = reset_req;
    bad_retry.action = SubjectSoulLifecycleActionV1::Reset {
        reason_code: "different_reason".into(),
    };
    if let SubjectSoulLifecycleAuthorityV1::Destructive {
        ref mut human_confirmation,
        ..
    } = bad_retry.authority
    {
        human_confirmation.reason_code = "different_reason".into();
    }
    assert_eq!(
        rt_a.mutate_subject_soul(bad_retry).unwrap_err().key,
        SubjectSoulLifecycleErrorKey::OperationConflict
    );

    // 3. Re-seed private records, then Reseed -> erases Alpha records again, Beta intact, MOR replays.
    seed_private_records(
        &rt_a,
        &rt_a.config.fact_partition,
        "soul-alpha",
        "alpha-gen2",
    );
    let exp2 = exact_expected(&rt_a, &agent_a);
    let reseed_req = SubjectSoulLifecycleMutationRequestV1 {
        operation_id: "op-reseed-a-2".into(),
        target_subject_id: agent_a.clone(),
        expected_state: exp2,
        authority: dest_auth(
            &gov,
            &human_a,
            &agent_a,
            2,
            SubjectSoulTerminalActionV1::Reseed,
            "reseed_ok",
        ),
        action: SubjectSoulLifecycleActionV1::Reseed {
            reason_code: "reseed_ok".into(),
            charter: Box::new(founding_charter("Alpha Gen3")),
            source_asserted_at: Some(1_800_000_000),
        },
    };
    let reseed_rep = rt_a.mutate_subject_soul(reseed_req.clone()).unwrap();
    assert_eq!(reseed_rep.state_after, SubjectSoulLifecycleStateV1::Active);
    assert_eq!(reseed_rep.generation, 3);
    assert_priv(&rt_a, &pref_a, &pref_b, 0, 1);
    assert!(rt_a.mutate_subject_soul(reseed_req).unwrap().replayed);

    // 4. Re-seed private records, then terminal Delete -> erases Alpha records, Beta intact, MOR replays.
    seed_private_records(
        &rt_a,
        &rt_a.config.fact_partition,
        "soul-alpha",
        "alpha-gen3",
    );
    let exp3 = exact_expected(&rt_a, &agent_a);
    let del_req = SubjectSoulLifecycleMutationRequestV1 {
        operation_id: "op-delete-a-3".into(),
        target_subject_id: agent_a.clone(),
        expected_state: exp3,
        authority: dest_auth(
            &gov,
            &human_a,
            &agent_a,
            3,
            SubjectSoulTerminalActionV1::Delete,
            "terminal_del",
        ),
        action: SubjectSoulLifecycleActionV1::Delete {
            reason_code: "terminal_del".into(),
        },
    };
    let del_rep = rt_a.mutate_subject_soul(del_req.clone()).unwrap();
    assert_eq!(del_rep.state_after, SubjectSoulLifecycleStateV1::Deleted);
    assert_priv(&rt_a, &pref_a, &pref_b, 0, 1);
    assert!(rt_a.mutate_subject_soul(del_req).unwrap().replayed);

    // 5. control_relationship_source persists real NS_MOR receipt, replays identically, and rejects conflicts.
    let rel_intent = RelationshipSourceControlIntentV1 {
        operation_id: "op-rel-create-1".into(),
        memory_space_id: space.clone(),
        relationship_id: "rel-alpha-human".into(),
        mounted_subject_id: agent_a.clone(),
        counterparty_subject_ids: vec![human_a.clone()],
        expected_state: RelationshipSourceExpectedStateV1::PristineAbsent,
        authority: RelationshipSourceControlAuthorityV1::HumanUser {
            actor_subject_id: human_a.clone(),
        },
        action: RelationshipSourceControlIntentActionV1::Create {
            clauses: rel_clauses("repair before escalation"),
            source_asserted_at: Some(1_800_000_000),
            evidence_digest: "c".repeat(64),
        },
    };
    let rel_rep = rt_a
        .control_relationship_source(rel_intent.clone())
        .unwrap();
    assert!(!rel_rep.replayed);
    assert_eq!(
        rel_rep.outcome,
        RelationshipSourceControlOutcomeV1::Committed
    );
    assert!(!rel_rep.durable_receipt_ref.starts_with("mor:"));
    let rel_mor_id = rt_a
        .mounted_operation_identity(
            "op-rel-create-1",
            &agent_a,
            &human_a,
            MemoryMutationOperationKind::RelationshipControl,
        )
        .unwrap();
    assert_eq!(rel_rep.durable_receipt_ref, rel_mor_id.storage_key());
    assert!(rt_a
        .config
        .store
        .read_mor_receipt(&rel_mor_id)
        .unwrap()
        .is_some());
    assert!(rt_a
        .config
        .store
        .get_raw(NS_REL_OP, &rel_rep.durable_receipt_ref)
        .unwrap()
        .is_some());

    let rel_replay = rt_a
        .control_relationship_source(rel_intent.clone())
        .unwrap();
    assert!(rel_replay.replayed);
    assert_eq!(
        rel_replay.outcome,
        RelationshipSourceControlOutcomeV1::Replayed
    );
    assert_eq!(rel_replay.revision, rel_rep.revision);

    let mut rel_conflict = rel_intent;
    rel_conflict.action = RelationshipSourceControlIntentActionV1::Create {
        clauses: rel_clauses("different conflicting clause"),
        source_asserted_at: Some(1_800_000_000),
        evidence_digest: "d".repeat(64),
    };
    let rel_err = rt_a.control_relationship_source(rel_conflict).unwrap_err();
    assert_eq!(rel_err.operation, RelationshipSourceSdkOperation::Control);
    assert_eq!(
        rel_err.key,
        RelationshipSourceControlErrorKeyV1::OperationConflict
    );

    // 6. Unlinked stranger Create -> MembershipMismatch; unauthorized actor Read -> AuthorityDenied;
    //    corrupted NS_REL_SRC payload -> RepairRequired (never RevisionConflict).
    let stranger_err = rt_a
        .control_relationship_source(RelationshipSourceControlIntentV1 {
            operation_id: "op-rel-stranger".into(),
            memory_space_id: space.clone(),
            relationship_id: "rel-stranger".into(),
            mounted_subject_id: agent_a.clone(),
            counterparty_subject_ids: vec![human_unlinked.clone()],
            expected_state: RelationshipSourceExpectedStateV1::PristineAbsent,
            authority: RelationshipSourceControlAuthorityV1::HumanUser {
                actor_subject_id: human_unlinked,
            },
            action: RelationshipSourceControlIntentActionV1::Create {
                clauses: rel_clauses("forged"),
                source_asserted_at: Some(1_800_000_000),
                evidence_digest: "e".repeat(64),
            },
        })
        .unwrap_err();
    assert_eq!(
        stranger_err.key,
        RelationshipSourceControlErrorKeyV1::MembershipMismatch
    );
    let read_req = RelationshipSourceReadRequestV1 {
        memory_space_id: space.clone(),
        relationship_id: "rel-alpha-human".into(),
        mounted_subject_id: agent_a.clone(),
        selector: RelationshipSourceReadSelectorV1::Current,
    };
    assert_eq!(
        rt_a.read_relationship_source(read_req.clone())
            .unwrap()
            .current_revision,
        1
    );
    assert_eq!(
        rt_a_p2
            .read_relationship_source(read_req.clone())
            .unwrap_err()
            .key,
        RelationshipSourceControlErrorKeyV1::AuthorityDenied
    );
    let rel_key_hex = format!(
        "rs:{}",
        &bare_hex_sha256(
            "rel_src",
            &[space.as_bytes(), agent_a.as_bytes(), b"rel-alpha-human"]
        )[..24]
    );
    rt_a.config
        .store
        .commit_records(
            "tx-corrupt-rel",
            vec![CompactMutation::PutJson {
                namespace: NS_REL_SRC.into(),
                key: rel_key_hex,
                raw_json: b"{\"bogus\":true}".to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
    assert_eq!(
        rt_a.read_relationship_source(read_req).unwrap_err().key,
        RelationshipSourceControlErrorKeyV1::RepairRequired
    );
}
