use super::*;
use bm_core::memory::authorization::SubjectRef;
use bm_sdk::{ShareAction::*, ShareController, ShareFactDraft, ShareReview, ShareSource};
const FACT: &str = "Bluewater sailing schedule: Tuesday";
struct Controller;
impl ShareController for Controller {
    fn authenticate(&mut self, human: &SubjectRef) -> bm_sdk::Result<()> {
        assert_eq!(human.subject_id, primary_human_subject_id("owner-default"));
        Ok(())
    }
    fn confirm(&mut self, r: ShareReview<'_>) -> bm_sdk::Result<()> {
        assert!(r.local_recall);
        assert_eq!(r.text, FACT);
        Ok(())
    }
}
fn hits(r: &MemoryRuntime, q: &str) -> Vec<bm_sdk::SharedFactHit> {
    r.recall(bm_sdk::MemoryRecallRequest {
        query: q.into(),
        limit: 3,
        structured_query_facets: vec![],
        tool_registry_refs: vec![],
        temporal_operation: MemoryRecallTemporalOperation::Current,
    })
    .unwrap()
    .shared_facts
}
fn exercise(store: &MemoryStoreHandle, reopen: impl Fn() -> MemoryStoreHandle) {
    let a = mount(store, AGENTS[0], WRITE_CHAT);
    let b = mount(store, AGENTS[1], "shared");
    let c = mount(store, AGENTS[2], "shared");
    learn_as(&a, &marker());
    let publish = |id| {
        let p = store
            .propose_shared_fact(ShareFactDraft {
                operation_id: id,
                sources: &[ShareSource {
                    runtime: &a,
                    conversation_id: "window-a",
                    turn_id: "turn-name",
                    sequence: 1,
                }],
                text: FACT,
                recipients: &[&b, &c],
                reason: "local schedule",
                expires_at: 1_900_000_000,
            })
            .unwrap();
        let approved = store
            .decide_share(&a, &p, Approve, &mut Controller)
            .unwrap();
        assert!(hits(&b, "Bluewater").is_empty());
        store
            .decide_share(&a, &approved, Publish, &mut Controller)
            .unwrap()
    };
    let live = publish("sailing");
    let other = reopen();
    let reader = mount(&other, AGENTS[1], "shared");
    let check = || {
        let got = hits(&reader, "Bluewater");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, FACT);
        assert!(!format!("{got:?}").contains(FACT));
        got[0].version.clone()
    };
    let version = check();
    let projection = reader
        .project(MemoryProjectionRequest {
            user_query: "Bluewater".into(),
            ..projection_request()
        })
        .unwrap();
    assert!(!projection
        .provider_payload()
        .system_memory_block()
        .contains(FACT));
    assert!(hits(&reader, "marsupial").is_empty());
    assert!(hits(
        &mount_as(store, AGENTS[1], "shared", "second-user"),
        "Bluewater"
    )
    .is_empty());
    assert!(hits(&mount(store, AGENTS[1], "elsewhere"), "Bluewater").is_empty());
    assert_eq!(hits(&c, "Bluewater").len(), 1);
    let limited = store
        .decide_share(
            &a,
            &live,
            Restrict([store.share_recipient(&b).unwrap()].into()),
            &mut Controller,
        )
        .unwrap();
    assert_eq!(check(), version);
    assert!(hits(&c, "Bluewater").is_empty());
    store
        .decide_share(&a, &limited, Revoke, &mut Controller)
        .unwrap();
    assert!(hits(&reader, "Bluewater").is_empty());
    publish("again");
    assert_ne!(check(), version);
    a.request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
        memory_space_id: a.memory_space_id().into(),
        channel_id: "llm.gateway".into(),
        conversation_id: "window-a".into(),
        turn_id: Some("turn-name".into()),
        transition: bm_sdk::TranscriptLifecycleTransition::Mask,
        reason: "withdraw".into(),
    })
    .unwrap();
    assert!(hits(&reader, "Bluewater").is_empty());
}
#[test]
fn local_fact_requires_live_purpose_recipient_and_source() {
    let store = support::empty_store_platform(support::host_test_profile());
    exercise(&store, || store.clone());
}
#[cfg(feature = "sqlite-store")]
#[test]
fn reopened_index_follows_remote_withdrawal() {
    let dir = std::env::temp_dir().join(format!("bm-share-recall-{}", marker()));
    std::fs::create_dir(&dir).unwrap();
    let open = || {
        support::open_memory_store(
            bm_sdk::StoreBackendConfig::sqlite(
                dir.join("store.sqlite"),
                support::host_test_profile(),
            )
            .unwrap(),
        )
        .unwrap()
    };
    exercise(&open(), open);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn full_recipient_index_only_reclaims_withdrawn_sources() {
    exercise_full_index(&[bm_sdk::TranscriptLifecycleTransition::Mask]);
}

#[test]
fn full_index_reclaims_masked_evidence_even_after_archive() {
    use bm_sdk::TranscriptLifecycleTransition::{Archive, Mask};
    exercise_full_index(&[Mask, Archive]);
}

fn exercise_full_index(transitions: &[bm_sdk::TranscriptLifecycleTransition]) {
    let store = support::empty_store_platform(support::host_test_profile());
    let a = mount(&store, AGENTS[0], WRITE_CHAT);
    let b = mount(&store, AGENTS[1], "shared");
    let c = mount(&store, AGENTS[2], "independent");
    learn_as(&a, &marker());
    learn_as(&c, &marker());
    let approve = |runtime: &MemoryRuntime, id: &str| {
        let proposal = store
            .propose_shared_fact(ShareFactDraft {
                operation_id: id,
                sources: &[ShareSource {
                    runtime,
                    conversation_id: "window-a",
                    turn_id: "turn-name",
                    sequence: 1,
                }],
                text: FACT,
                recipients: &[&b],
                reason: "capacity",
                expires_at: 1_900_000_000,
            })
            .unwrap();
        store
            .decide_share(runtime, &proposal, Approve, &mut Controller)
            .unwrap()
    };
    for n in 0..32 {
        let r = if n == 0 { &a } else { &c };
        let p = approve(r, &format!("item-{n}"));
        store.decide_share(r, &p, Publish, &mut Controller).unwrap();
    }
    let next = approve(&c, "new");
    assert!(store
        .decide_share(&c, &next, Publish, &mut Controller)
        .is_err());
    assert!(store.read_shared_message(&b, &next.id).is_err());
    for &transition in transitions {
        a.request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: a.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "window-a".into(),
            turn_id: Some("turn-name".into()),
            transition,
            reason: "withdraw".into(),
        })
        .unwrap();
    }
    store
        .decide_share(&c, &next, Publish, &mut Controller)
        .unwrap();
    assert_eq!(store.read_shared_message(&b, &next.id).unwrap(), FACT);
    let more = approve(&c, "one-too-many");
    assert!(store
        .decide_share(&c, &more, Publish, &mut Controller)
        .is_err());
}
