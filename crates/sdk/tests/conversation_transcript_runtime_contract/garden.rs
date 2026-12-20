use super::*;
use bm_sdk::{
    MemoryRuntime, MemoryStoreHandle, RetiredSubjectResidueEraseRequest,
    RetiredSubjectResidueInspectRequest, RetirementAuthority, RetirementGrant, StoreBackendConfig,
    SubjectRef, SubjectRegistry, SubjectRelationshipGraph, SubjectRelationshipKind,
};

const SUBJECT: &str = "subject-default";
const AGENT: &str = "agent-main";

fn mounted(store: &MemoryStoreHandle, owner: &str) -> MemoryRuntime {
    support::test_runtime_with_identity_scope_and_subject(
        store.clone(),
        support::host_test_profile(),
        AGENT,
        owner,
        SUBJECT,
        "llm.gateway",
        "chat-a",
    )
}

fn write(runtime: &MemoryRuntime, content: &str, turn: &str) -> String {
    let response = json!({"writes":[{"path":"journal/same.md","content":content}]}).to_string();
    let llm = StaticLlmClient::summary_response(&response);
    let mut request = finalize_request("请保存今天的私密记录。", "已了解。");
    request.turn.turn_id = turn.to_string();
    let request = admit_soul_turn(runtime, request);
    let report = runtime
        .finalize_turn_with_inline_governance(Some(&mut StaticHttpClient), Some(&llm), request)
        .unwrap();
    assert_eq!(report.private_garden_self_work.writes, 1);
    let entry = &report.private_garden_self_work.manifest[0];
    assert_eq!(entry.path, "journal/same.md");
    assert!(!entry.store_key.contains("same.md"));
    entry.store_key.clone()
}

#[test]
fn private_garden_same_path_isolated_across_spaces_and_recreated_souls() {
    let dir = std::env::temp_dir().join(format!("bm-garden-{:016x}", getrandom::u64().unwrap()));
    std::fs::create_dir(&dir).unwrap();
    let config =
        StoreBackendConfig::sqlite(dir.join("memory.db"), support::host_test_profile()).unwrap();
    let open = || support::open_memory_store(config.clone()).unwrap();
    let store = open();
    let first = mounted(&store, "one");
    let a = write(&first, "first private note", "same-turn");
    store
        .initialize_subject_registry(
            SubjectRegistry::single_agent_default_with_subject("two", AGENT, None, SUBJECT)
                .unwrap(),
        )
        .unwrap();
    let second = mounted(&store, "two");
    let b = write(&second, "second private note", "same-turn");
    assert_ne!(a, b);
    let root = store
        .subject_authority_root(first.memory_space_id())
        .unwrap()
        .unwrap();
    let id = root.registry.active_ref(SUBJECT).unwrap();
    let descriptor = root.registry.subject(SUBJECT).unwrap().clone();
    let mut rows = root.registry.clone();
    let mut access = GardenAuthority(first.subject_relationship_graph().clone());
    rows.retire_with_relationships(&id, &access.0).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, rows)
        .unwrap();
    let mut rows = retired.registry.clone();
    rows.recreate_subject(&id, descriptor).unwrap();
    store
        .compare_exchange_subject_registry(&retired, rows)
        .unwrap();
    drop((first, second, store));
    let store = open();
    let fresh = mounted(&store, "one");
    let c = write(&fresh, "third private note", "same-turn");
    assert_ne!(a, c);
    assert_ne!(b, c);
    drop((fresh, store));
    let store = open();
    let inspect = || {
        let snapshot = store.export_replay_snapshot().unwrap();
        snapshot
            .json_docs
            .into_iter()
            .filter(|d| d.namespace == "private_garden")
            .map(|d| (d.key, d.value))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let docs = inspect();
    assert_eq!(docs.len(), 3);
    for (key, content) in [
        (&a, "first private note"),
        (&b, "second private note"),
        (&c, "third private note"),
    ] {
        assert_eq!(docs[key]["physical_key"], key.as_str());
        assert_eq!(docs[key]["body"]["content"], content);
        assert_eq!(docs[key]["body"]["revision"], 1);
    }
    assert_ne!(docs[&a]["soul_id"], docs[&c]["soul_id"]);
    assert_ne!(docs[&a]["memory_space_id"], docs[&b]["memory_space_id"]);
    assert_eq!(
        write(
            &mounted(&store, "two"),
            "updated second note",
            "second-turn"
        ),
        b
    );
    let updated = inspect();
    assert_eq!(updated[&a], docs[&a]);
    assert_eq!(updated[&c], docs[&c]);
    assert_eq!(updated[&b]["body"]["revision"], 2);
    assert!(MemoryStoreHandle::verify_sqlite(&config)
        .unwrap()
        .is_valid());
    let governor = MemoryRuntime::builder()
        .identity(bm_sdk::MemoryIdentity::new(AGENT, "one").unwrap())
        .scope(bm_sdk::MemoryScope::new("llm.gateway", "chat-a").unwrap())
        .store(store.clone())
        .clock(support::fixed_clock(1_800_000_000))
        .subject_id(bm_sdk::system_governor_subject_id("one"))
        .subject_relationship_graph(SubjectRelationshipGraph::empty(&id.space_id))
        .build()
        .unwrap();
    let inspection = RetiredSubjectResidueInspectRequest {
        target: bm_sdk::RetiredSubjectTarget::Incarnation(id),
        planes: bm_sdk::ResidueSelection {
            soul: true,
            ..Default::default()
        },
    };
    let preview = store
        .inspect_retired_subject_residue(&governor, &mut access, inspection.clone())
        .unwrap();
    assert_eq!(preview.counts.private_garden_docs, 1);
    let result = store
        .erase_retired_subject_residue(
            &governor,
            &mut access,
            RetiredSubjectResidueEraseRequest {
                inspection,
                operation_id: "retired-garden".into(),
                expected_set_digest: preview.set_digest,
                expected_authority: preview.authority,
                result_incarnation: preview.result_incarnation,
                human_confirmation: Some(bm_sdk::HumanSoulLifecycleConfirmationV1 {
                    human_subject_id: primary_human_subject_id("one"),
                    target_subject_id: SUBJECT.into(),
                    expected_generation: 1,
                    action: bm_sdk::SubjectSoulTerminalActionV1::Delete,
                    reason_code: "confirmed".into(),
                    confirmed_at: 1_799_999_999,
                    evidence_digest: "a".repeat(64),
                }),
            },
        )
        .unwrap();
    assert_eq!(result.erased_counts.private_garden_docs, 1);
    drop((governor, store));
    let reopened = open();
    let remaining = reopened
        .export_replay_snapshot()
        .unwrap()
        .json_docs
        .into_iter()
        .filter(|d| d.namespace == "private_garden")
        .map(|d| (d.key, d.value))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut expected = updated;
    expected.remove(&a).unwrap();
    assert_eq!(remaining, expected);
    drop(reopened);
    assert!(MemoryStoreHandle::verify_sqlite(&config)
        .unwrap()
        .is_valid());
    std::fs::remove_dir_all(dir).unwrap();
}

struct GardenAuthority(SubjectRelationshipGraph);

impl RetirementAuthority for GardenAuthority {
    fn authorize(
        &mut self,
        actor: &SubjectRef,
        target: &SubjectRef,
        selection: &RetiredSubjectResidueInspectRequest,
        erase: Option<&RetiredSubjectResidueEraseRequest>,
    ) -> bm_sdk::Result<RetirementGrant> {
        let edge = |from: &str| {
            self.0
                .edges
                .iter()
                .find(|e| e.from_subject_id == from && e.to_subject_id == target.subject_id)
                .cloned()
        };
        let governs = edge(&actor.subject_id).unwrap();
        assert_eq!(governs.kind, SubjectRelationshipKind::Governs);
        Ok(RetirementGrant {
            approval: match erase {
                Some(req) => bm_sdk::RetirementApproval::Erase(Box::new(req.clone())),
                None => bm_sdk::RetirementApproval::Inspect(selection.clone()),
            },
            governs,
            human_relationship: edge(&primary_human_subject_id("one")),
            revision: 1,
        })
    }
    fn validate_current(
        &mut self,
        _: &SubjectRef,
        _: &SubjectRef,
        revision: u64,
    ) -> bm_sdk::Result<()> {
        assert_eq!(revision, 1);
        Ok(())
    }
}
