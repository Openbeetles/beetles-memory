use super::*;

pub(super) struct Revoked;

impl RetirementAuthority for Revoked {
    fn authorize(
        &mut self,
        actor: &SubjectRef,
        target: &SubjectRef,
        inspection: &RetiredSubjectResidueInspectRequest,
        erase: Option<&RetiredSubjectResidueEraseRequest>,
    ) -> Result<RetirementGrant> {
        Host(true).authorize(actor, target, inspection, erase)
    }
    fn validate_current(&mut self, _: &SubjectRef, _: &SubjectRef, _: u64) -> Result<()> {
        Err(Error::config_code("test", "revoked"))
    }
}

#[test]
fn all_incarnations_checks_watermark_and_blocks_two_soul_heads_before_changes() {
    for both in [false, true] {
        let store = support::empty_store_platform(support::host_test_profile());
        let a = mount(&store, false);
        found(&a);
        seed(&a);
        let one = retire(&store, &a);
        recreate(&store, &one);
        let b = mount(&store, false);
        seed(&b);
        if both {
            found(&b);
            b.read_subject_soul(SubjectSoulReadRequestV1 {
                target_subject_id: b.subject_id().to_owned(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            })
            .unwrap();
        }
        let two = retire(&store, &b);
        let g = mount(&store, true);
        let query = |n| RetiredSubjectResidueInspectRequest {
            target: RetiredSubjectTarget::AllRetiredIncarnations {
                space_id: one.space_id.clone(),
                subject_id: one.subject_id.clone(),
                expected_retired_through: n,
            },
            planes: ResidueSelection {
                runtime_skills: true,
                soul: true,
                ..Default::default()
            },
        };
        assert_eq!(two.incarnation, 2);
        assert!(store
            .inspect_retired_subject_residue(&g, &mut Host(true), query(1))
            .is_err());
        let check = || {
            store
                .inspect_retired_subject_residue(&g, &mut Host(true), query(2))
                .unwrap()
        };
        let initial = check();
        assert_eq!(initial.counts.runtime_skills, 2);
        assert_eq!(initial.counts.souls, if both { 2 } else { 1 });
        assert_eq!(initial.blocked_multiple_soul_owners, both);
        assert_eq!(initial.plane(ResiduePlane::Evidence).count, None);
        let skills = initial.plane(ResiduePlane::RuntimeSkills);
        assert_eq!(skills.count, Some(2));
        assert_eq!(
            skills.eligibility,
            if both {
                ResidueEligibility::BlockedMultipleSoulOwners
            } else {
                ResidueEligibility::Eligible
            }
        );
        let req = terminal_request(&one, &initial, query(2));
        assert!(store
            .erase_retired_subject_residue(&g, &mut Revoked, req.clone())
            .is_err());
        assert_eq!(check(), initial);
        // The terminal owner is the first incarnation. The second owner's
        // deletions have been staged when the lifecycle kernel rejects this
        // otherwise well-formed confirmation for a different Soul generation.
        if !both {
            let mut wrong = req.clone();
            wrong
                .human_confirmation
                .as_mut()
                .unwrap()
                .expected_generation += 1;
            assert!(store
                .erase_retired_subject_residue(&g, &mut Host(true), wrong)
                .is_err());
            assert_eq!(check(), initial);
        }
        let result = store.erase_retired_subject_residue(&g, &mut Host(true), req.clone());
        if both {
            assert!(result.is_err());
            assert_eq!(check(), initial);
        } else {
            let first = result.unwrap();
            assert_eq!(first.erased_counts, initial.counts);
            assert_eq!(check().counts, ResidueCounts::default());
            assert!(
                store
                    .erase_retired_subject_residue(&g, &mut Host(true), req.clone())
                    .unwrap()
                    .replayed
            );
            let mut snapshot = store.replay_harness().export_store_snapshot().unwrap();
            let row = snapshot
                .json_docs
                .iter_mut()
                .find(|row| {
                    row.namespace == "memory_mutation_receipts"
                        && row.key == first.receipt.audit_record_id
                })
                .unwrap();
            let binding = &mut row.value["business_result"]["Erasure"]["soul_result_digest"];
            assert!(binding.as_str().unwrap().starts_with("sha256:"));
            *binding = serde_json::json!(format!("sha256:{}", "0".repeat(64)));
            store
                .replay_harness()
                .tamper_json_document_for_nonproduction_harness(
                    &row.namespace,
                    &row.key,
                    row.value.clone(),
                )
                .unwrap();
            let err = store
                .erase_retired_subject_residue(&g, &mut Host(true), req)
                .unwrap_err();
            assert_eq!(err.stage(), "memory_write_transaction_repair_required");
        }
    }
}

fn make_turn(
    turn_id: &str,
    channel: &str,
    chat_id: &str,
    subject: &str,
    user_msg: &str,
    reply_msg: &str,
) -> CanonicalTurnDelta {
    CanonicalTurnDelta {
        turn_id: turn_id.to_owned(),
        conversation: ConversationScope {
            channel: channel.to_owned(),
            chat_id: chat_id.to_owned(),
            conversation_id: Some(chat_id.to_owned()),
        },
        subject: subject.to_owned(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: channel.to_owned(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user(user_msg)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant(reply_msg),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    }
}

fn batch(turns: impl IntoIterator<Item = CanonicalTurnDelta>) -> MemoryTurnBatchFinalizeRequest {
    MemoryTurnBatchFinalizeRequest {
        items: turns
            .into_iter()
            .map(|turn| MemoryTurnBatchFinalizeItem {
                turn,
                learning: PostTurnLearningInputV3::empty(),
            })
            .collect(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

#[test]
fn working_continuity_erasure_requires_fresh_authority_and_keeps_the_next_instance() {
    let store = support::empty_store_platform(support::host_test_profile());
    let pulse = |rt: &MemoryRuntime, sentinel: &str| {
        let turn = make_turn(
            "reused",
            "local",
            "room",
            rt.subject_id(),
            sentinel,
            "Continue this thread.",
        );
        let result = rt.finalize_turn_batch(batch([turn])).unwrap();
        assert_eq!(result.working_continuity_pulses_recorded, 1);
    };
    let first = mount(&store, false);
    pulse(&first, "Prior private project");
    let old = retire(&store, &first);
    let initial = mount(&store, true);
    let query = |target| RetiredSubjectResidueInspectRequest {
        planes: ResidueSelection {
            working_continuity: true,
            ..Default::default()
        },
        target: RetiredSubjectTarget::Incarnation(target),
    };
    let request = |governor: &MemoryRuntime| {
        let preview = store
            .inspect_retired_subject_residue(governor, &mut Host(true), query(old.clone()))
            .unwrap();
        assert_eq!(preview.counts.working_continuity, 1);
        RetiredSubjectResidueEraseRequest {
            inspection: query(old.clone()),
            operation_id: "erase-pulses".into(),
            expected_authority: preview.authority,
            expected_set_digest: preview.set_digest,
            result_incarnation: preview.result_incarnation,
            human_confirmation: None,
        }
    };
    let stale = request(&initial);
    recreate(&store, &old);
    let second = mount(&store, false);
    pulse(&second, "New independent project");
    let current = mount(&store, true);
    for g in [&initial, &current] {
        assert!(store
            .erase_retired_subject_residue(g, &mut Host(true), stale.clone())
            .is_err());
    }
    let done = store
        .erase_retired_subject_residue(&current, &mut Host(true), request(&current))
        .unwrap();
    assert_eq!(done.erased_counts.working_continuity, 1);
    let new = retire(&store, &second);
    let final_g = mount(&store, true);
    for (target, count) in [(old, 0), (new, 1)] {
        assert_eq!(
            store
                .inspect_retired_subject_residue(&final_g, &mut Host(true), query(target))
                .unwrap()
                .counts
                .working_continuity,
            count
        );
    }
}

// A cached human decision was made for the first operation only. A valid
// relationship and current revision do not broaden that original approval.
struct CachedGrant(RetirementGrant);
impl RetirementAuthority for CachedGrant {
    fn authorize(
        &mut self,
        _: &SubjectRef,
        _: &SubjectRef,
        _: &RetiredSubjectResidueInspectRequest,
        _: Option<&RetiredSubjectResidueEraseRequest>,
    ) -> Result<RetirementGrant> {
        Ok(self.0.clone())
    }
    fn validate_current(&mut self, _: &SubjectRef, _: &SubjectRef, _: u64) -> Result<()> {
        Ok(())
    }
}

#[test]
fn cached_grant_cannot_authorize_another_operation_or_all_incarnations() {
    let store = support::empty_store_platform(support::host_test_profile());
    let old = mount(&store, false);
    found(&old);
    let one = retire(&store, &old);
    let governor = mount(&store, true);
    let inspection = RetiredSubjectResidueInspectRequest {
        target: RetiredSubjectTarget::Incarnation(one.clone()),
        planes: ResidueSelection {
            soul: true,
            ..Default::default()
        },
    };
    let preview = store
        .inspect_retired_subject_residue(&governor, &mut Host(true), inspection.clone())
        .unwrap();
    let req = terminal_request(&one, &preview, inspection.clone());
    let actor = governor
        .subject_registry()
        .active_ref(governor.subject_id())
        .unwrap();
    let mut approval = CachedGrant(
        Host(true)
            .authorize(&actor, &one, &inspection, Some(&req))
            .unwrap(),
    );
    let mut changed = req.clone();
    changed.operation_id = "different-operation".into();
    assert!(store
        .erase_retired_subject_residue(&governor, &mut approval, changed)
        .is_err());
    let mut all = inspection.clone();
    all.target = RetiredSubjectTarget::AllRetiredIncarnations {
        space_id: one.space_id.clone(),
        subject_id: one.subject_id.clone(),
        expected_retired_through: 1,
    };
    let all_preview = store
        .inspect_retired_subject_residue(&governor, &mut Host(true), all.clone())
        .unwrap();
    let broadened = terminal_request(&one, &all_preview, all);
    assert!(store
        .erase_retired_subject_residue(&governor, &mut approval, broadened)
        .is_err());
    let mut inspection_only = CachedGrant(
        Host(true)
            .authorize(&actor, &one, &inspection, None)
            .unwrap(),
    );
    assert!(store
        .erase_retired_subject_residue(&governor, &mut inspection_only, req.clone())
        .is_err());
    assert_eq!(
        store
            .inspect_retired_subject_residue(&governor, &mut Host(true), inspection)
            .unwrap(),
        preview
    );
    assert_eq!(
        store
            .erase_retired_subject_residue(&governor, &mut approval, req)
            .unwrap()
            .erased_counts
            .souls,
        1
    );
}

#[test]
fn missing_retired_manifests_do_not_turn_real_owners_into_zero_counts() {
    for ns in [
        "runtime_skill_scope_manifests",
        "governed_evidence_source_claim_manifests",
    ] {
        let store = support::empty_store_platform(support::host_test_profile());
        let rt = mount(&store, false);
        seed(&rt);
        rt.write(sample(&rt, "evidence:orphan", 1, 90, None))
            .unwrap();
        let old = retire(&store, &rt);
        let g = mount(&store, true);
        let q = RetiredSubjectResidueInspectRequest {
            target: RetiredSubjectTarget::Incarnation(old),
            planes: ResidueSelection {
                evidence: true,
                runtime_skills: true,
                ..Default::default()
            },
        };
        let check = || store.inspect_retired_subject_residue(&g, &mut Host(true), q.clone());
        let before = check().unwrap();
        assert_eq!(
            (before.counts.runtime_skills, before.counts.evidence),
            (1, 1)
        );
        let manifest = store
            .replay_harness()
            .export_store_snapshot()
            .unwrap()
            .json_docs
            .into_iter()
            .find(|d| d.namespace == ns)
            .unwrap();
        store
            .replay_harness()
            .delete_json_document_for_nonproduction_harness(ns, &manifest.key)
            .unwrap();
        let err = check().expect_err("an orphaned owner needs repair");
        assert_eq!(err.stage(), "subject_erasure_repair_required");
        store
            .replay_harness()
            .tamper_json_document_for_nonproduction_harness(ns, &manifest.key, manifest.value)
            .unwrap();
        assert_eq!(check().unwrap(), before);
    }
}
