use super::*;

#[test]
fn concurrent_withdrawal_is_one_commit_and_replay_never_evicts_new_capture() {
    let store = empty_store_platform(support::host_test_profile());
    let first = runtime(store.clone());
    let peer = runtime(store.clone());
    let (host, _, _) = commit_durable_camera_fixture(&first);
    let requester = primary_human_subject_id("owner-default");
    let source = first
        .list_visual_memory(&requester)
        .unwrap()
        .remove(0)
        .source;
    let barrier = std::sync::Barrier::new(2);
    let withdraw = |rt: &MemoryRuntime| {
        barrier.wait();
        rt.forget_visual_memory(&requester, source.clone(), "concurrent")
            .unwrap()
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| withdraw(&first));
        let b = withdraw(&peer);
        (a.join().unwrap(), b)
    });
    assert_ne!(a.replayed, b.replayed);
    assert_eq!(a.receipt, b.receipt);
    assert_eq!(a.redacted_turns, b.redacted_turns);
    let snapshot = store.replay_harness().export_store_snapshot().unwrap();
    for namespace in ["memory_mutation_audits", "memory_mutation_receipts"] {
        assert_eq!(
            snapshot
                .json_docs
                .iter()
                .filter(|d| d.namespace == namespace && d.key == a.receipt.audit_record_id)
                .count(),
            1
        );
    }
    // New delivery on another source must survive replay of the old transaction.
    let input = visual_input(
        "fresh-b",
        "turn-b",
        source_key(Some("desktop-a"), "camera-b"),
        PerceptionSourceKind::HostVisualObservation,
        PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        None,
    );
    first
        .submit_visual_input(
            &host,
            input,
            PerceptionRetentionCeiling::CurrentTurn,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap();
    let packet = first
        .append_visual_delivery(&host, "turn-b", 0)
        .unwrap()
        .unwrap();
    assert!(
        first
            .forget_visual_memory(&requester, source.clone(), "concurrent")
            .unwrap()
            .replayed
    );
    first
        .attest_visual_delivery(&host, receipt(&packet, true))
        .unwrap();
    let mut wrong = source.clone();
    wrong.source.subject_incarnation += 1;
    assert!(first
        .forget_visual_memory(&requester, wrong, "concurrent")
        .is_err());
    let mut tampered = snapshot;
    let row = tampered
        .json_docs
        .iter_mut()
        .find(|d| d.namespace == "memory_mutation_receipts" && d.key == a.receipt.audit_record_id)
        .unwrap();
    row.value["business_result"]["VisualWithdrawal"]["redacted_turns"] = serde_json::json!(9876);
    store
        .replay_harness()
        .tamper_json_document_for_nonproduction_harness(&row.namespace, &row.key, row.value.clone())
        .unwrap();
    let error = first
        .forget_visual_memory(&requester, source, "concurrent")
        .unwrap_err();
    assert_eq!(error.stage(), "memory_write_transaction_repair_required");
}

#[test]
fn recreated_visual_owner_never_inherits_an_episode_or_withdrawal_receipt() {
    let store = empty_store_platform(support::host_test_profile());
    let first = runtime(store.clone());
    commit_durable_camera_fixture(&first);
    let requester = primary_human_subject_id("owner-default");
    let source = first
        .list_visual_memory(&requester)
        .unwrap()
        .remove(0)
        .source;
    let root = store
        .subject_authority_root(first.memory_space_id())
        .unwrap()
        .unwrap();
    let old = root.registry.active_ref(first.subject_id()).unwrap();
    let original = root.registry.subject(first.subject_id()).unwrap().clone();
    let mut retired = original.clone();
    retired.lifecycle_state = bm_sdk::SubjectLifecycleState::Retired;
    let mut rows = root.registry.clone();
    rows.upsert_subject(retired).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, rows)
        .unwrap();
    let mut rows = retired.registry.clone();
    let fresh = rows.recreate_subject(&old, original).unwrap();
    store
        .compare_exchange_subject_registry(&retired, rows)
        .unwrap();
    assert!(first
        .forget_visual_memory(&requester, source.clone(), "owner-test")
        .is_err());
    let next = runtime(store);
    assert!(next.list_visual_memory(&requester).unwrap().is_empty());
    assert!(next.read_visual_memory_media(&requester, &source).is_err());
    assert!(next
        .forget_visual_memory(&requester, source, "owner-test")
        .is_err());
    assert_eq!(fresh.incarnation, 2);
    commit_durable_camera_fixture(&next);
    let fresh_source = next
        .list_visual_memory(&requester)
        .unwrap()
        .remove(0)
        .source;
    assert_eq!(fresh_source.subject_id, next.subject_id());
    assert_eq!(fresh_source.source.subject_incarnation, fresh.incarnation);
    assert!(
        !next
            .forget_visual_memory(&requester, fresh_source, "owner-test")
            .unwrap()
            .replayed
    );
}

#[test]
fn withdrawal_fences_another_handles_old_packet_without_revoking_a_new_generation() {
    let store = empty_store_platform(support::host_test_profile());
    let rt = runtime(store.clone());
    let peer = runtime(store.clone());
    let (host, _, _) = commit_durable_camera_fixture(&rt);
    let requester = primary_human_subject_id("owner-default");
    let source = rt.list_visual_memory(&requester).unwrap().remove(0).source;
    let submit = |name: &str, generation, epoch| {
        let mut input = visual_input(
            name,
            name,
            PerceptionSourceKey {
                source_generation: generation,
                ..source.source.clone()
            },
            PerceptionSourceKind::HostVisualObservation,
            PerceptionSourceRef::Sensor {
                sensor_id: "camera".into(),
            },
            None,
        );
        input.revoke_epoch = epoch;
        rt.submit_visual_input(
            &host,
            input,
            PerceptionRetentionCeiling::CurrentTurn,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap();
        rt.append_visual_delivery(&host, name, 0).unwrap().unwrap()
    };
    let packet = submit("withdrawn", 1, 0);
    let first = peer
        .forget_visual_memory(&requester, source.clone(), "old-camera")
        .unwrap();
    assert!(!first.replayed);
    assert!(rt
        .attest_visual_delivery(&host, receipt(&packet, true))
        .is_err());
    // Register the new generation on a fresh mount, then retry through it.
    let remount = runtime(store);
    let host = remount
        .register_perception_host("host-a", Some("desktop-a".into()))
        .unwrap();
    remount
        .update_perception_capability(
            &host,
            PerceptionCapabilitySnapshot {
                host_id: "host-a".into(),
                device_id: "desktop-a".into(),
                sensor_id: "camera".into(),
                tool_id: "camera-tool".into(),
                tool_registry_revision: 2,
                authorization_generation: 2,
                state: PerceptionCapabilityState::Available,
                unavailable_reason: None,
                visual_forms: vec![VisualCaptureForm::Image],
            },
        )
        .unwrap();
    let mut fresh = visual_input(
        "new-generation",
        "new-generation",
        PerceptionSourceKey {
            source_generation: 2,
            ..source.source.clone()
        },
        PerceptionSourceKind::HostVisualObservation,
        PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        None,
    );
    fresh.revoke_epoch = 1;
    remount
        .submit_visual_input(
            &host,
            fresh,
            PerceptionRetentionCeiling::CurrentTurn,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap();
    let packet = remount
        .append_visual_delivery(&host, "new-generation", 0)
        .unwrap()
        .unwrap();
    assert!(
        remount
            .forget_visual_memory(&requester, source, "old-camera")
            .unwrap()
            .replayed
    );
    remount
        .attest_visual_delivery(&host, receipt(&packet, true))
        .unwrap();
}
