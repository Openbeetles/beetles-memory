use super::*;
use bm_core::memory::authorization::{PublicationState, SubjectRef};
use bm_sdk::{ShareAction::*, ShareController, ShareDraft, ShareReview};
struct Owner;
impl ShareController for Owner {
    fn authenticate(&mut self, human: &SubjectRef) -> bm_sdk::Result<()> {
        assert_eq!(human.subject_id, primary_human_subject_id("owner-default"));
        Ok(())
    }
    fn confirm(&mut self, r: ShareReview<'_>) -> bm_sdk::Result<()> {
        assert!(r.text.starts_with("以后叫我"));
        Ok(())
    }
}
fn exercise(store: &MemoryStoreHandle, reopen: impl FnOnce() -> MemoryStoreHandle) {
    let a = mount(store, AGENTS[0], WRITE_CHAT);
    let b = mount(store, AGENTS[1], "shared");
    let c = mount(store, AGENTS[2], "shared");
    let name = marker();
    learn_as(&a, &name);
    let recipients = [&b, &c];
    let draft = |operation_id| ShareDraft {
        operation_id,
        conversation_id: "window-a",
        turn_id: "turn-name",
        sequence: 1,
        recipients: &recipients,
        expires_at: 1_900_000_000,
        reason: "explicit introduction",
    };
    let offer = store.propose_share(&a, draft("first")).unwrap();
    assert_eq!(offer, store.propose_share(&a, draft("first")).unwrap());
    assert!(store
        .propose_share(
            &a,
            ShareDraft {
                reason: "changed",
                ..draft("first")
            }
        )
        .is_err());
    assert!(store.read_shared_message(&b, &offer.id).is_err());
    assert!(store.decide_share(&a, &offer, Publish, &mut Owner).is_err());
    assert!(store.decide_share(&b, &offer, Approve, &mut Owner).is_err());
    let rejected = store.decide_share(&a, &offer, Reject, &mut Owner).unwrap();
    assert!(store
        .decide_share(&a, &rejected, Approve, &mut Owner)
        .is_err());
    let offer = store.propose_share(&a, draft("second")).unwrap();
    let approved = store.decide_share(&a, &offer, Approve, &mut Owner).unwrap();
    assert!(store.read_shared_message(&b, &offer.id).is_err());
    let live = store
        .decide_share(&a, &approved, Publish, &mut Owner)
        .unwrap();
    assert_eq!(
        live,
        store
            .decide_share(&a, &approved, Publish, &mut Owner)
            .unwrap()
    );
    assert_eq!(live.state, PublicationState::Published);
    let store = reopen();
    let fresh = mount(&store, AGENTS[0], WRITE_CHAT);
    let b = mount(&store, AGENTS[1], "shared");
    let c = mount(&store, AGENTS[2], "shared");
    let wrong_actor = mount_as(&store, AGENTS[1], "shared", "second-user");
    let wrong_chat = mount(&store, AGENTS[1], "not-shared");
    for actor in [&wrong_actor, &wrong_chat, &fresh] {
        assert!(store.read_shared_message(actor, &live.id).is_err());
    }
    for actor in [&b, &c] {
        assert_eq!(
            store.read_shared_message(actor, &live.id).unwrap(),
            format!("以后叫我{name}")
        );
    }
    let keep = store.share_recipient(&b).unwrap();
    let narrow = store
        .decide_share(&fresh, &live, Restrict([keep.clone()].into()), &mut Owner)
        .unwrap();
    assert!(store.read_shared_message(&c, &live.id).is_err());
    assert!(store.read_shared_message(&b, &live.id).is_ok());
    assert!(store
        .decide_share(
            &fresh,
            &narrow,
            Restrict([keep, store.share_recipient(&c).unwrap()].into()),
            &mut Owner
        )
        .is_err());
    let revoked = store
        .decide_share(&fresh, &narrow, Revoke, &mut Owner)
        .unwrap();
    assert_eq!(revoked.generation, 3);
    assert!(store.read_shared_message(&b, &live.id).is_err());
    assert!(store
        .decide_share(&fresh, &approved, Publish, &mut Owner)
        .is_err());
    let offer = store.propose_share(&a, draft("third")).unwrap();
    let approved = store.decide_share(&a, &offer, Approve, &mut Owner).unwrap();
    let third = store
        .decide_share(&a, &approved, Publish, &mut Owner)
        .unwrap();
    fresh
        .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: fresh.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "window-a".into(),
            turn_id: Some("turn-name".into()),
            transition: bm_sdk::TranscriptLifecycleTransition::Mask,
            reason: "withdraw".into(),
        })
        .unwrap();
    assert!(store.read_shared_message(&b, &third.id).is_err());
}
#[test]
fn exact_controller_approval_and_withdrawal() {
    let store = support::empty_store_platform(support::host_test_profile());
    exercise(&store, || store.clone())
}
#[cfg(feature = "sqlite-store")]
#[test]
fn publication_survives_sqlite_reopen() {
    let temp = std::env::temp_dir().join(marker());
    std::fs::create_dir(&temp).unwrap();
    let open = || {
        support::open_memory_store(
            bm_sdk::StoreBackendConfig::sqlite(
                temp.join("shares.sqlite"),
                support::host_test_profile(),
            )
            .unwrap(),
        )
        .unwrap()
    };
    exercise(&open(), open);
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn controller_cannot_commit_after_source_withdrawal_in_confirmation() {
    struct Withdraw<'a>(&'a MemoryRuntime);
    impl ShareController for Withdraw<'_> {
        fn authenticate(&mut self, id: &SubjectRef) -> bm_sdk::Result<()> {
            Owner.authenticate(id)
        }
        fn confirm(&mut self, review: ShareReview<'_>) -> bm_sdk::Result<()> {
            assert_eq!(*review.action, Publish);
            self.0
                .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
                    memory_space_id: self.0.memory_space_id().into(),
                    channel_id: "llm.gateway".into(),
                    conversation_id: "window-a".into(),
                    turn_id: Some("turn-name".into()),
                    transition: bm_sdk::TranscriptLifecycleTransition::DeleteRaw,
                    reason: "race".into(),
                })?;
            Ok(())
        }
    }
    let store = support::empty_store_platform(support::host_test_profile());
    let a = mount(&store, AGENTS[0], WRITE_CHAT);
    let b = mount(&store, AGENTS[1], "shared");
    learn_as(&a, &marker());
    let receipt = store
        .propose_share(
            &a,
            ShareDraft {
                operation_id: "withdraw",
                conversation_id: "window-a",
                turn_id: "turn-name",
                sequence: 1,
                recipients: &[&b],
                expires_at: 1_900_000_000,
                reason: "race",
            },
        )
        .unwrap();
    let approved = store
        .decide_share(&a, &receipt, Approve, &mut Owner)
        .unwrap();
    assert!(store
        .decide_share(&a, &approved, Publish, &mut Withdraw(&a))
        .is_err());
    assert!(store.read_shared_message(&b, &receipt.id).is_err());
    assert_eq!(
        store
            .export_replay_snapshot()
            .unwrap()
            .events
            .iter()
            .filter(|e| e.scope.chat_id == "subject_publication")
            .count(),
        2
    );
}

#[test]
fn authenticated_preview_expiry_receiver_policy_and_store_identity_are_mandatory() {
    struct Deny;
    impl ShareController for Deny {
        fn authenticate(&mut self, _: &SubjectRef) -> bm_sdk::Result<()> {
            Err(bm_core::Error::config_code("authentication", "rejected"))
        }
        fn confirm(&mut self, _: ShareReview<'_>) -> bm_sdk::Result<()> {
            panic!("no preview before authentication")
        }
    }
    let store = support::empty_store_platform(support::host_test_profile());
    let other = support::empty_store_platform(support::host_test_profile());
    let a = mount(&store, AGENTS[0], WRITE_CHAT);
    let b = mount(&store, AGENTS[1], "shared");
    let foreign = mount(&other, AGENTS[1], "shared");
    let receiver = |time, inspection| {
        let mut policy = bm_sdk::MemoryPrivacyPolicy::standard_private_boundary();
        policy.operator_inspection_allowed = inspection;
        MemoryRuntime::builder()
            .identity(b.identity().clone())
            .scope(b.scope().clone())
            .store(store.clone())
            .scoped_runtime(b.scoped_runtime().clone())
            .privacy_policy(policy)
            .clock(support::fixed_clock(time))
            .build()
            .unwrap()
    };
    learn_as(&a, &marker());
    let receipt = store
        .propose_share(
            &a,
            ShareDraft {
                operation_id: "local",
                conversation_id: "window-a",
                turn_id: "turn-name",
                sequence: 1,
                recipients: &[&b],
                expires_at: 1_800_000_010,
                reason: "disclosure",
            },
        )
        .unwrap();
    assert!(store
        .decide_share(&a, &receipt, Approve, &mut Deny)
        .is_err());
    let approved = store
        .decide_share(&a, &receipt, Approve, &mut Owner)
        .unwrap();
    let live = store
        .decide_share(&a, &approved, Publish, &mut Owner)
        .unwrap();
    assert!(store.read_shared_message(&foreign, &live.id).is_err());
    assert!(store
        .read_shared_message(&receiver(1_800_000_001, false), &live.id)
        .is_err());
    assert!(store
        .read_shared_message(&receiver(1_800_000_009, true), &live.id)
        .is_ok());
    assert!(store
        .read_shared_message(&receiver(1_800_000_010, true), &live.id)
        .is_err());
    let before = root(&store);
    let disabled = store
        .compare_exchange_subject_registry(&before, authority::suspend(&before, b.subject_id()))
        .unwrap();
    store
        .compare_exchange_subject_registry(&disabled, before.registry)
        .unwrap();
    let fresh = mount(&store, AGENTS[1], "shared");
    assert!(store.read_shared_message(&fresh, &live.id).is_err());
}

#[test]
fn joint_fact_requires_every_human_and_all_sources_to_remain_live() {
    use bm_sdk::{ShareFactDraft, ShareSource};
    struct Human(&'static str);
    impl ShareController for Human {
        fn authenticate(&mut self, id: &SubjectRef) -> bm_sdk::Result<()> {
            assert_eq!(id.subject_id, primary_human_subject_id(self.0));
            Ok(())
        }
        fn confirm(&mut self, r: ShareReview<'_>) -> bm_sdk::Result<()> {
            assert_eq!(r.text, "共同确认周二排班");
            assert!(r.local_recall);
            assert_eq!(r.source.human.subject_id, primary_human_subject_id(self.0));
            Ok(())
        }
    }
    let store = support::empty_store_platform(support::host_test_profile());
    let a = mount(&store, AGENTS[0], WRITE_CHAT);
    let b = mount_as(&store, AGENTS[1], "second-chat", "second-user");
    let c = mount(&store, AGENTS[2], "team");
    learn_as(&a, &marker());
    let name = marker();
    let mut second = turn(&b, &name);
    second.turn.conversation.conversation_id = Some("window-b".into());
    second.turn.source.client_conversation_hint = Some("window-b".into());
    second.turn.turn_id = "turn-second".into();
    second.turn.source.request_id = Some("second-request".into());
    learn_turn(&b, &name, second);
    let sources = [
        ShareSource {
            runtime: &a,
            conversation_id: "window-a",
            turn_id: "turn-name",
            sequence: 1,
        },
        ShareSource {
            runtime: &b,
            conversation_id: "window-b",
            turn_id: "turn-second",
            sequence: 1,
        },
    ];
    let recipients = [&c];
    let draft = |operation_id| ShareFactDraft {
        operation_id,
        sources: &sources,
        recipients: &recipients,
        expires_at: 1_900_000_000,
        reason: "共同确认",
        text: "共同确认周二排班",
    };
    let recall = || {
        c.recall(bm_sdk::MemoryRecallRequest {
            query: "共同确认周二排班".into(),
            limit: 2,
            structured_query_facets: vec![],
            tool_registry_refs: vec![],
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .unwrap()
        .shared_facts
    };
    let mut first = Human("owner-default");
    let mut second = Human("second-user");
    let proposed = store.propose_shared_fact(draft("one")).unwrap();
    assert!(store
        .decide_share(&c, &proposed, Approve, &mut first)
        .is_err());
    let part = store
        .decide_share(&a, &proposed, Approve, &mut first)
        .unwrap();
    assert_eq!(part.state, PublicationState::Proposed);
    assert!(store.decide_share(&a, &part, Publish, &mut first).is_err());
    assert!(store.read_shared_message(&c, &part.id).is_err());
    assert!(recall().is_empty());
    assert!(store
        .propose_shared_fact(ShareFactDraft {
            text: "共同确认周三排班",
            ..draft("one")
        })
        .is_err());
    let approved = store.decide_share(&b, &part, Approve, &mut second).unwrap();
    assert_eq!(approved.state, PublicationState::Approved);
    assert_eq!(approved.proposal_digest, proposed.proposal_digest);
    let live = store
        .decide_share(&a, &approved, Publish, &mut first)
        .unwrap();
    assert_eq!(
        store.read_shared_message(&c, &live.id).unwrap(),
        "共同确认周二排班"
    );
    assert!(store.read_shared_message(&a, &live.id).is_err());
    store.decide_share(&b, &live, Revoke, &mut second).unwrap();
    assert!(store.read_shared_message(&c, &live.id).is_err());
    assert!(recall().is_empty());
    let proposed = store.propose_shared_fact(draft("two")).unwrap();
    let part = store
        .decide_share(&b, &proposed, Approve, &mut second)
        .unwrap();
    let approved = store.decide_share(&a, &part, Approve, &mut first).unwrap();
    let live = store
        .decide_share(&b, &approved, Publish, &mut second)
        .unwrap();
    let hits = recall();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].text, "共同确认周二排班");
    b.request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
        memory_space_id: b.memory_space_id().into(),
        channel_id: "llm.gateway".into(),
        conversation_id: "window-b".into(),
        turn_id: Some("turn-second".into()),
        transition: bm_sdk::TranscriptLifecycleTransition::Mask,
        reason: "withdraw second".into(),
    })
    .unwrap();
    assert!(store.read_shared_message(&c, &live.id).is_err());
    assert!(recall().is_empty());
}
