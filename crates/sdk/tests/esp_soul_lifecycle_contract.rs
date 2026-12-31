#![cfg(any(
    feature = "profile-esp-embedded-sdk",
    feature = "profile-esp-standalone-memory"
))]
//! End-to-end paged-Flash contract tests for `H-03` & `H-05` (`NV-13`):
//! verifies real Flash reopen persistence, dual-subject destructive authorization,
//! `Reset`/`Reseed`/`Delete` transitions, relationship source membership & actor auth,
//! and durable MOR replay/conflict detection (multi-partition Flash B-Tree erasure is
//! additionally verified in `esp_compact::soul_lifecycle_tests`).

#[path = "support/allocation.rs"]
#[allow(dead_code)]
mod allocation;
#[path = "esp_paged_store_contract/flash.rs"]
#[allow(dead_code)]
mod flash;

use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Arc;

use bm_sdk::*;
use flash::{Firmware, Flash};

fn profile() -> ProfileId {
    #[cfg(feature = "profile-esp-embedded-sdk")]
    {
        ProfileId::EspEmbeddedSdk
    }
    #[cfg(feature = "profile-esp-standalone-memory")]
    {
        ProfileId::EspStandaloneMemory
    }
}

fn open_flash_store(flash: Arc<Flash>, probe: Arc<Firmware>) -> MemoryStoreHandle {
    let config = StoreBackendConfig::embedded_persistent("/esp-soul-lifecycle-test", profile())
        .unwrap()
        .with_embedded_storage_io(flash);
    MemoryStoreHandle::open_with_firmware_resource_probe(config, probe).unwrap()
}

fn charter(name: &str) -> SubjectSoulFoundingCharterSeedV1 {
    SubjectSoulFoundingCharterSeedV1 {
        identity_anchor: Some(format!("I am {name}, running on paged ESP Flash.")),
        non_negotiables: vec!["honesty".into(), "never leak erased private records".into()],
        boundary_doctrine: Some("respect explicit boundaries".into()),
        ..Default::default()
    }
    .canonicalize()
    .unwrap()
}

fn rel_clauses() -> RelationshipSourceClausesV1 {
    RelationshipSourceClausesV1 {
        disclosure_ceiling: RelationshipDisclosureCeilingV1::GovernedSummary,
        access_constraints: vec![
            RelationshipAccessConstraintV1::NoPrivateRaw,
            RelationshipAccessConstraintV1::GovernedDisclosureOnly,
        ],
        truth_commitments: vec!["state uncertainty".into()],
        mutual_boundary_commitments: vec!["respect explicit refusal".into()],
        repair_commitments: vec!["keep boundaries across reboot".into()],
    }
}

#[derive(Clone)]
struct StepClock(Arc<AtomicU64>);
impl MemoryClock for StepClock {
    fn now_secs(&self) -> u64 {
        self.0.load(SeqCst)
    }
}

#[test]
fn nv13_paged_flash_reopen_preserves_mor_replay_and_rejects_unauthorized_destructive() {
    let owner = "owner-flash-nv13";
    let space = default_memory_space_id(owner);
    let gov = system_governor_subject_id(owner);
    let human = primary_human_subject_id(owner);
    let stranger = format!("subject:human:{owner}:stranger");
    let agent = default_agent_subject_id("agent-flash");

    let mut reg = SubjectRegistry::empty(&space);
    reg.subjects.push(SubjectDescriptor::new(
        &gov,
        SubjectKind::SystemGovernor,
        "Governor",
        SubjectVisibility::Visible,
    ));
    reg.subjects.push(SubjectDescriptor::new(
        &human,
        SubjectKind::HumanUser,
        "Owner",
        SubjectVisibility::Visible,
    ));
    reg.subjects.push(SubjectDescriptor::new(
        &stranger,
        SubjectKind::HumanUser,
        "Stranger",
        SubjectVisibility::Visible,
    ));
    reg.subjects
        .push(SubjectDescriptor::agent_persona(&agent, "FlashAgent"));
    let mut graph = SubjectRelationshipGraph::empty(&space);
    graph.edges.push(SubjectRelationshipEdge::new(
        &gov,
        &agent,
        SubjectRelationshipKind::Governs,
    ));
    let mut rel_edge =
        SubjectRelationshipEdge::new(&human, &agent, SubjectRelationshipKind::CollaboratesWith);
    rel_edge.relationship_id = Some("rel-flash-1".into());
    graph.edges.push(rel_edge);

    let flash = Arc::new(Flash::default());
    let probe = Arc::new(Firmware::default());
    let clock = StepClock(Arc::new(AtomicU64::new(1_800_050_000)));

    let mount = |store: MemoryStoreHandle| {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-flash", owner).unwrap())
            .scope(MemoryScope::new("esp.direct", "chat-flash").unwrap())
            .subject_id(&agent)
            .subject_registry(reg.clone())
            .subject_relationship_graph(graph.clone())
            .clock(Arc::new(clock.clone()))
            .store(store)
            .build()
            .unwrap()
    };

    let store1 = open_flash_store(Arc::clone(&flash), Arc::clone(&probe));
    let rt1 = mount(store1);
    rt1.provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
        operation_id: "op-flash-seed".into(),
        human_actor_subject_id: human.clone(),
        charter: Box::new(charter("FlashAgent")),
        source_asserted_at: Some(1_800_050_000),
    })
    .unwrap();

    let exact_expected = |rt: &MemoryRuntime| {
        let SubjectSoulReadOutcomeV1::Verified { view } = rt
            .read_subject_soul(SubjectSoulReadRequestV1 {
                target_subject_id: agent.clone(),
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
    };

    // Unlinked stranger confirmation must fail closed.
    let exp1 = exact_expected(&rt1);
    let denied = rt1
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-flash-bad".into(),
            target_subject_id: agent.clone(),
            expected_state: exp1.clone(),
            authority: SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id: gov.clone(),
                human_confirmation: HumanSoulLifecycleConfirmationV1 {
                    human_subject_id: stranger,
                    target_subject_id: agent.clone(),
                    expected_generation: 1,
                    action: SubjectSoulTerminalActionV1::Reset,
                    reason_code: "unlinked_human".into(),
                    confirmed_at: 1_800_050_005,
                    evidence_digest: "e".repeat(64),
                },
            },
            action: SubjectSoulLifecycleActionV1::Reset {
                reason_code: "unlinked_human".into(),
            },
        })
        .unwrap_err();
    assert_eq!(denied.key, SubjectSoulLifecycleErrorKey::AuthorityDenied);

    // Authorized Reset commits real MOR receipt on Flash.
    clock.0.fetch_add(10, SeqCst);
    let reset_req = SubjectSoulLifecycleMutationRequestV1 {
        operation_id: "op-flash-reset-1".into(),
        target_subject_id: agent.clone(),
        expected_state: exp1,
        authority: SubjectSoulLifecycleAuthorityV1::Destructive {
            system_actor_subject_id: gov.clone(),
            human_confirmation: HumanSoulLifecycleConfirmationV1 {
                human_subject_id: human.clone(),
                target_subject_id: agent.clone(),
                expected_generation: 1,
                action: SubjectSoulTerminalActionV1::Reset,
                reason_code: "flash_reset".into(),
                confirmed_at: clock.0.load(SeqCst),
                evidence_digest: "f".repeat(64),
            },
        },
        action: SubjectSoulLifecycleActionV1::Reset {
            reason_code: "flash_reset".into(),
        },
    };
    let reset1 = rt1.mutate_subject_soul(reset_req.clone()).unwrap();
    assert!(!reset1.replayed);
    assert_eq!(reset1.generation, 2);
    assert_eq!(reset1.state_after, SubjectSoulLifecycleStateV1::Unseeded);

    // Relationship control commits real MOR receipt on Flash.
    let rel_intent = RelationshipSourceControlIntentV1 {
        operation_id: "op-flash-rel-1".into(),
        memory_space_id: space.clone(),
        relationship_id: "rel-flash-1".into(),
        mounted_subject_id: agent.clone(),
        counterparty_subject_ids: vec![human.clone()],
        expected_state: RelationshipSourceExpectedStateV1::PristineAbsent,
        authority: RelationshipSourceControlAuthorityV1::HumanUser {
            actor_subject_id: human.clone(),
        },
        action: RelationshipSourceControlIntentActionV1::Create {
            clauses: rel_clauses(),
            source_asserted_at: Some(1_800_050_000),
            evidence_digest: "c".repeat(64),
        },
    };
    let rel1 = rt1.control_relationship_source(rel_intent.clone()).unwrap();
    assert!(!rel1.replayed);
    assert!(!rel1.durable_receipt_ref.starts_with("mor:"));
    drop(rt1);

    // Reopen Flash store from cold boot and verify durable MOR replay + conflict detection.
    let store2 = open_flash_store(Arc::clone(&flash), Arc::clone(&probe));
    let rt2 = mount(store2);

    let reset_replay = rt2.mutate_subject_soul(reset_req.clone()).unwrap();
    assert!(reset_replay.replayed);
    assert_eq!(reset_replay.outcome, SubjectSoulMutationOutcomeV1::Replayed);
    assert_eq!(reset_replay.durable_receipt_ref, reset1.durable_receipt_ref);

    let mut reset_conflict = reset_req;
    reset_conflict.action = SubjectSoulLifecycleActionV1::Reset {
        reason_code: "tampered_after_reboot".into(),
    };
    if let SubjectSoulLifecycleAuthorityV1::Destructive {
        ref mut human_confirmation,
        ..
    } = reset_conflict.authority
    {
        human_confirmation.reason_code = "tampered_after_reboot".into();
    }
    assert_eq!(
        rt2.mutate_subject_soul(reset_conflict).unwrap_err().key,
        SubjectSoulLifecycleErrorKey::OperationConflict
    );

    let rel_replay = rt2.control_relationship_source(rel_intent.clone()).unwrap();
    assert!(rel_replay.replayed);
    assert_eq!(
        rel_replay.outcome,
        RelationshipSourceControlOutcomeV1::Replayed
    );
    assert_eq!(rel_replay.durable_receipt_ref, rel1.durable_receipt_ref);

    // Authorized member read succeeds after Flash cold reopen.
    let read_ok = rt2
        .read_relationship_source(RelationshipSourceReadRequestV1 {
            memory_space_id: space.clone(),
            relationship_id: "rel-flash-1".into(),
            mounted_subject_id: agent.clone(),
            selector: RelationshipSourceReadSelectorV1::Current,
        })
        .unwrap();
    assert_eq!(read_ok.current_revision, 1);

    // Unauthorized actor mounted against the same Flash store is denied read access.
    let mut stray_scoped =
        SubjectScopedRuntime::single_agent_default(owner, "agent-flash", None).unwrap();
    stray_scoped.memory_space_id = space.clone();
    stray_scoped.mounted_subject_id = agent.clone();
    stray_scoped.actor_subject_id = format!("subject:human:{owner}:stranger");
    let rt_stray = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-flash", owner).unwrap())
        .scope(MemoryScope::new("esp.direct", "chat-flash").unwrap())
        .subject_id(&agent)
        .scoped_runtime(stray_scoped)
        .subject_registry(reg.clone())
        .subject_relationship_graph(graph.clone())
        .clock(Arc::new(clock.clone()))
        .store(open_flash_store(Arc::clone(&flash), Arc::clone(&probe)))
        .build()
        .unwrap();
    assert_eq!(
        rt_stray
            .read_relationship_source(RelationshipSourceReadRequestV1 {
                memory_space_id: space.clone(),
                relationship_id: "rel-flash-1".into(),
                mounted_subject_id: agent.clone(),
                selector: RelationshipSourceReadSelectorV1::Current,
            })
            .unwrap_err()
            .key,
        RelationshipSourceControlErrorKeyV1::AuthorityDenied
    );

    // Authorized Reseed -> Delete after reboot both succeed cleanly.
    clock.0.fetch_add(10, SeqCst);
    let exp2 = exact_expected(&rt2);
    let reseeded = rt2
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-flash-reseed-2".into(),
            target_subject_id: agent.clone(),
            expected_state: exp2,
            authority: SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id: gov.clone(),
                human_confirmation: HumanSoulLifecycleConfirmationV1 {
                    human_subject_id: human.clone(),
                    target_subject_id: agent.clone(),
                    expected_generation: 2,
                    action: SubjectSoulTerminalActionV1::Reseed,
                    reason_code: "flash_reseed".into(),
                    confirmed_at: clock.0.load(SeqCst),
                    evidence_digest: "1".repeat(64),
                },
            },
            action: SubjectSoulLifecycleActionV1::Reseed {
                reason_code: "flash_reseed".into(),
                charter: Box::new(charter("FlashAgent Gen3")),
                source_asserted_at: Some(clock.0.load(SeqCst)),
            },
        })
        .unwrap();
    assert_eq!(reseeded.generation, 3);
    assert_eq!(reseeded.state_after, SubjectSoulLifecycleStateV1::Active);

    clock.0.fetch_add(10, SeqCst);
    let exp3 = exact_expected(&rt2);
    let deleted = rt2
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-flash-delete-3".into(),
            target_subject_id: agent.clone(),
            expected_state: exp3,
            authority: SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id: gov,
                human_confirmation: HumanSoulLifecycleConfirmationV1 {
                    human_subject_id: human,
                    target_subject_id: agent,
                    expected_generation: 3,
                    action: SubjectSoulTerminalActionV1::Delete,
                    reason_code: "flash_delete".into(),
                    confirmed_at: clock.0.load(SeqCst),
                    evidence_digest: "2".repeat(64),
                },
            },
            action: SubjectSoulLifecycleActionV1::Delete {
                reason_code: "flash_delete".into(),
            },
        })
        .unwrap();
    assert_eq!(deleted.state_after, SubjectSoulLifecycleStateV1::Deleted);
}
