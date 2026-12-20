use super::*;
use bm_sdk::{
    primary_human_subject_id, system_governor_subject_id, HumanSoulLifecycleConfirmationV1,
    ResidueSelection, RetiredSubjectResidueEraseRequest, RetiredSubjectResidueInspectRequest,
    RetiredSubjectTarget, RetirementAuthority, RetirementGrant, SubjectDescriptor, SubjectRef,
    SubjectRelationshipGraph, SubjectRelationshipKind, SubjectSoulReadSelectorV1,
    SubjectSoulTerminalActionV1,
};

struct Authority(SubjectRelationshipGraph);
impl RetirementAuthority for Authority {
    fn validate_current(&mut self, _: &SubjectRef, _: &SubjectRef, revision: u64) -> Result<()> {
        assert_eq!(revision, 1);
        Ok(())
    }
    fn authorize(
        &mut self,
        actor: &SubjectRef,
        target: &SubjectRef,
        selection: &RetiredSubjectResidueInspectRequest,
        erase: Option<&RetiredSubjectResidueEraseRequest>,
    ) -> Result<RetirementGrant> {
        let edges = &self.0.edges;
        let governs = edges
            .iter()
            .find(|e| {
                e.kind == SubjectRelationshipKind::Governs
                    && e.from_subject_id == actor.subject_id
                    && e.to_subject_id == target.subject_id
            })
            .unwrap()
            .clone();
        let human_relationship = edges
            .iter()
            .find(|e| {
                e.from_subject_id == primary_human_subject_id("idle-owner")
                    && e.to_subject_id == target.subject_id
            })
            .cloned();
        Ok(RetirementGrant {
            approval: match erase {
                Some(req) => bm_sdk::RetirementApproval::Erase(Box::new(req.clone())),
                None => bm_sdk::RetirementApproval::Inspect(selection.clone()),
            },
            governs,
            human_relationship,
            revision: 1,
        })
    }
}

#[test]
fn retired_dependency_withdrawal_or_terminal_merge_preserves_replacement_soul() {
    for terminal in [false, true] {
        let f = seed(Some(INITIAL));
        let driver = ReadDocument::new(upsert(&f.mount(DUE), 1, 82));
        let rt = build(&f, DUE, Arc::new(Reader::default()), Some(driver.clone()))
            .build()
            .unwrap();
        run(&rt).unwrap();
        assert!(driver.revision.lock().unwrap().is_some());
        let store = f.store();
        let root = store
            .subject_authority_root(rt.memory_space_id())
            .unwrap()
            .unwrap();
        let target = root.registry.active_ref(rt.subject_id()).unwrap();
        let mut port = Authority(rt.subject_relationship_graph().clone());
        let mut registry = root.registry.clone();
        registry
            .retire_with_relationships(&target, &port.0)
            .unwrap();
        let retired = store
            .compare_exchange_subject_registry(&root, registry)
            .unwrap();
        let mut next = retired.registry.clone();
        next.recreate_subject(
            &target,
            SubjectDescriptor::agent_persona(&target.subject_id, "New"),
        )
        .unwrap();
        store
            .compare_exchange_subject_registry(&retired, next)
            .unwrap();
        drop(rt);
        let replacement = f.mount(DUE + 1);
        replacement
            .provision_subject_soul(bm_sdk::SubjectSoulProvisionIntentV1::Founding {
                operation_id: "replacement".into(),
                human_actor_subject_id: primary_human_subject_id("idle-owner"),
                charter: Box::new(
                    bm_sdk::SubjectSoulFoundingCharterSeedV1 {
                        identity_anchor: Some("A careful independent collaborator".into()),
                        character_tendencies: vec!["curious".into()],
                        priority_constitution: vec!["truth".into()],
                        non_negotiables: vec!["never fabricate".into()],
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
                source_asserted_at: Some(DUE),
            })
            .unwrap();
        let before = replacement
            .export_subject_soul_operator_safe(SubjectSoulReadSelectorV1::Current)
            .unwrap();
        let governor = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
            .subject_id(system_governor_subject_id("idle-owner"))
            .scope(MemoryScope::new("local", "idle-contract").unwrap())
            .subject_relationship_graph(SubjectRelationshipGraph::empty(&target.space_id))
            .store(store.clone())
            .clock(support::fixed_clock(DUE + 2))
            .build()
            .unwrap();
        let inspection = RetiredSubjectResidueInspectRequest {
            target: RetiredSubjectTarget::Incarnation(target.clone()),
            planes: ResidueSelection {
                evidence: true,
                soul: terminal,
                ..Default::default()
            },
        };
        let prior = store
            .inspect_retired_subject_residue(&governor, &mut port, inspection.clone())
            .unwrap();
        assert_eq!(prior.counts.evidence, 1);
        assert_eq!(prior.counts.souls, u64::from(terminal));
        let req = RetiredSubjectResidueEraseRequest {
            inspection: inspection.clone(),
            operation_id: "withdraw".into(),
            expected_authority: prior.authority,
            expected_set_digest: prior.set_digest,
            result_incarnation: prior.result_incarnation,
            human_confirmation: terminal.then(|| HumanSoulLifecycleConfirmationV1 {
                human_subject_id: primary_human_subject_id("idle-owner"),
                target_subject_id: target.subject_id.clone(),
                expected_generation: 1,
                action: SubjectSoulTerminalActionV1::Delete,
                reason_code: "confirmed".into(),
                confirmed_at: DUE,
                evidence_digest: "a".repeat(64),
            }),
        };
        let done = store
            .erase_retired_subject_residue(&governor, &mut port, req.clone())
            .unwrap();
        assert_eq!(done.erased_counts, prior.counts);
        let mut check = inspection;
        check.planes.soul = true;
        let after = store
            .inspect_retired_subject_residue(&governor, &mut port, check)
            .unwrap();
        assert_eq!(
            (after.counts.evidence, after.counts.souls),
            (0, u64::from(!terminal))
        );
        assert!(
            store
                .erase_retired_subject_residue(&governor, &mut port, req)
                .unwrap()
                .replayed
        );
        drop((governor, replacement, store));
        let mounted = f.mount(DUE + 3);
        assert_eq!(
            before,
            mounted
                .export_subject_soul_operator_safe(SubjectSoulReadSelectorV1::Current)
                .unwrap()
        );
    }
}
