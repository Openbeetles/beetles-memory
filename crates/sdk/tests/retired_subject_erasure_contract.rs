#![cfg(feature = "nonproduction-replay-harness")]

#[path = "retired_subject_erasure_contract/multiple.rs"]
mod multiple;
mod support;
use bm_core::memory::{
    authorization::SubjectRef, SubjectRelationshipEdge, SubjectRelationshipKind,
};
use bm_sdk::*;

const NOW: u64 = 1_800_000_000;
fn mount(handle: &MemoryStoreHandle, governor: bool) -> MemoryRuntime {
    let mut b = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .scope(MemoryScope::new("local", "room").unwrap())
        .store(handle.clone())
        .clock(support::fixed_clock(NOW));
    if governor {
        b = b
            .subject_id(system_governor_subject_id("owner-default"))
            .subject_relationship_graph(SubjectRelationshipGraph::empty(default_memory_space_id(
                "owner-default",
            )));
    }
    b.build().unwrap()
}

struct Host(bool);
impl RetirementAuthority for Host {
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
        let mut g = SubjectDescriptor::new(
            &actor.subject_id,
            SubjectKind::SystemGovernor,
            "controller",
            SubjectVisibility::Hidden,
        );
        g.incarnation = actor.incarnation;
        let mut owner = SubjectDescriptor::agent_persona(&target.subject_id, "target");
        owner.incarnation = target.incarnation;
        let human = SubjectDescriptor::new(
            primary_human_subject_id("owner-default"),
            SubjectKind::HumanUser,
            "human",
            SubjectVisibility::Visible,
        );
        let governs = SubjectRelationshipEdge::between(
            &g,
            &owner,
            if self.0 {
                SubjectRelationshipKind::Governs
            } else {
                SubjectRelationshipKind::Observes
            },
        );
        let edge = SubjectRelationshipEdge::between(
            &human,
            &owner,
            SubjectRelationshipKind::CollaboratesWith,
        );
        Ok(RetirementGrant {
            approval: match erase {
                Some(req) => bm_sdk::RetirementApproval::Erase(Box::new(req.clone())),
                None => bm_sdk::RetirementApproval::Inspect(selection.clone()),
            },
            governs,
            human_relationship: Some(edge),
            revision: 1,
        })
    }
}

fn retire(store: &MemoryStoreHandle, rt: &MemoryRuntime) -> SubjectRef {
    let root = store
        .subject_authority_root(rt.memory_space_id())
        .unwrap()
        .unwrap();
    let id = root.registry.active_ref(rt.subject_id()).unwrap();
    let mut registry = root.registry.clone();
    registry
        .retire_with_relationships(&id, rt.subject_relationship_graph())
        .unwrap();
    store
        .compare_exchange_subject_registry(&root, registry)
        .unwrap();
    id
}

#[test]
fn stale_lease_and_unrelated_governor_cannot_erase_or_probe_receipts() {
    let store = support::empty_store_platform(support::host_test_profile());
    let old = mount(&store, false);
    let id = retire(&store, &old);
    let governor = mount(&store, true);
    let query = RetiredSubjectResidueInspectRequest {
        target: RetiredSubjectTarget::Incarnation(id),
        planes: ResidueSelection {
            continuity_capsules: true,
            ..Default::default()
        },
    };
    assert!(store
        .inspect_retired_subject_residue(&old, &mut Host(true), query.clone())
        .is_err());
    assert!(store
        .inspect_retired_subject_residue(&governor, &mut Host(false), query.clone())
        .is_err());
    let receipt = store
        .inspect_retired_subject_residue(&governor, &mut Host(true), query.clone())
        .unwrap();
    let req = RetiredSubjectResidueEraseRequest {
        inspection: query,
        operation_id: "purge".into(),
        expected_authority: receipt.authority,
        result_incarnation: receipt.result_incarnation,
        expected_set_digest: receipt.set_digest,
        human_confirmation: None,
    };
    let first = store
        .erase_retired_subject_residue(&governor, &mut Host(true), req.clone())
        .unwrap();
    assert!(!first.replayed);
    let second = store
        .erase_retired_subject_residue(&governor, &mut Host(true), req.clone())
        .unwrap();
    assert!(second.replayed);
    assert_eq!(first.receipt, second.receipt);
    assert!(store
        .erase_retired_subject_residue(&governor, &mut Host(false), req.clone())
        .is_err());
    assert!(store
        .erase_retired_subject_residue(&governor, &mut multiple::Revoked, req.clone())
        .is_err());
    let mut changed = req;
    changed.inspection.planes.working_continuity = true;
    assert!(store
        .erase_retired_subject_residue(&governor, &mut Host(true), changed)
        .is_err());
}

fn current(runtime: &MemoryRuntime) -> RuntimeSkillSummary {
    let mut report = runtime
        .list_runtime_skills(RuntimeSkillListRequest {
            owning_scope: RuntimeSkillOwningScope::Subject {
                mounted_subject_id: runtime.subject_id().into(),
            },
            query: None,
            include_disabled: true,
            include_retired: true,
            limit: 10,
        })
        .expect("current RuntimeSkill");
    assert_eq!(report.skills.len(), 1);
    report.skills.remove(0)
}

fn seed(runtime: &MemoryRuntime) {
    runtime.seed_runtime_skills_for_replay(vec![support::governed_runtime_skill_write(RuntimeSkillWrite {
        name: "runtime_skill__unpack_archive".into(), topic: "unpack archive".into(), title: "Unpack archive safely".into(),
        summary: "Unpack archive with validation".into(), content: "1. Inspect the archive manifest\n2. Unpack archive into the selected workspace\n3. Verify extracted files".into(),
        citations: vec!["synthetic governed archive fixture".into()], source_chat_id: Some("archive-chat".into()),
        observed_at: runtime.config().clock.now_secs(),
    })], RuntimeSkillOwningScope::Subject { mounted_subject_id: runtime.subject_id().into() }).unwrap();
}

use bm_core::memory::canonical_recall_evidence_group;
use bm_sdk::MemoryEvidenceDocumentMutation as Mutation;
fn sample(
    rt: &MemoryRuntime,
    id: &str,
    revision: u64,
    degrees: u32,
    valid_until: Option<u64>,
) -> MemoryWriteRequest {
    let group = canonical_recall_evidence_group(&format!("observation:{id}"));
    let locator = format!("fixture/{id}");
    let body = format!("Thermal probe: {degrees} C");
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "reading".into(),
        ordinal: 0,
        body: body.clone(),
    }];
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: rt.memory_space_id().into(),
        mounted_subject_id: rt.subject_id().into(),
        document_id: id.into(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: locator.clone(),
        content_digest: governed_evidence_document_content_digest(
            &locator, &group, None, &body, &chunks,
        ),
        canonical_evidence_group: group,
        evidence_family_group: None,
        source_revision: revision,
        body,
        chunks,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: NOW,
    };
    MemoryWriteRequest::GovernedEvidenceDocuments {
        mutations: vec![Mutation::Upsert {
            draft: Box::new(draft),
        }],
    }
}

fn founding_seed() -> SubjectSoulFoundingCharterSeedV1 {
    SubjectSoulFoundingCharterSeedV1 {
        identity_anchor: Some("A careful independent collaborator".to_string()),
        character_tendencies: vec!["curious before certain".to_string()],
        priority_constitution: vec!["truth before fluency".to_string()],
        non_negotiables: vec!["never fabricate evidence".to_string()],
        default_response_mode: Some("direct and evidence-led".to_string()),
        default_initiative_posture: None,
        default_relationship_posture: None,
        boundary_doctrine: None,
        truth_seeking_commitment: Some("state uncertainty explicitly".to_string()),
        self_preservation_doctrine: None,
        repair_doctrine: None,
        change_principle: None,
    }
}

fn found(rt: &MemoryRuntime) {
    rt.provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
        operation_id: "seed".into(),
        human_actor_subject_id: primary_human_subject_id("owner-default"),
        charter: Box::new(founding_seed().canonicalize().unwrap()),
        source_asserted_at: Some(NOW - 10),
    })
    .unwrap();
}
fn recreate(store: &MemoryStoreHandle, id: &SubjectRef) {
    let expected = store.subject_authority_root(&id.space_id).unwrap().unwrap();
    let mut next = expected.registry.clone();
    next.recreate_subject(
        id,
        SubjectDescriptor::agent_persona(id.subject_id.clone(), "recreated"),
    )
    .unwrap();
    store
        .compare_exchange_subject_registry(&expected, next)
        .unwrap();
}
fn terminal_request(
    target: &SubjectRef,
    report: &RetiredSubjectResidueReport,
    inspection: RetiredSubjectResidueInspectRequest,
) -> RetiredSubjectResidueEraseRequest {
    RetiredSubjectResidueEraseRequest {
        inspection,
        operation_id: "erase-1".into(),
        result_incarnation: report.result_incarnation,
        expected_set_digest: report.set_digest.clone(),
        expected_authority: report.authority.clone(),
        human_confirmation: Some(HumanSoulLifecycleConfirmationV1 {
            human_subject_id: primary_human_subject_id("owner-default"),
            target_subject_id: target.subject_id.clone(),
            expected_generation: 1,
            action: SubjectSoulTerminalActionV1::Delete,
            reason_code: "confirmed".into(),
            confirmed_at: NOW - 1,
            evidence_digest: "a".repeat(64),
        }),
    }
}

#[test]
fn exact_skill_revision_and_capsule_fence_are_replayed_only_once() {
    let store = support::empty_store_platform(support::host_test_profile());
    let rt = mount(&store, false);
    seed(&rt);
    let skill = current(&rt);
    assert!(rt
        .erase_retired_runtime_skill(&skill.locator, "live")
        .is_err());
    let next = rt
        .retire_runtime_skill(RuntimeSkillRetireRequest {
            locator: skill.locator.clone(),
            observed_at: NOW + 1,
        })
        .unwrap();
    assert!(rt
        .erase_retired_runtime_skill(&skill.locator, "stale")
        .is_err());
    let erased = rt
        .erase_retired_runtime_skill(&next.current_locator, "removed")
        .unwrap();
    assert_eq!(erased.erased_counts.runtime_skills, 1);
    assert!(
        rt.erase_retired_runtime_skill(&next.current_locator, "removed")
            .unwrap()
            .replayed
    );
    let fence = rt.continuity_capsule_set_digest().unwrap();
    assert!(rt.erase_continuity_capsules("stale", "caps").is_err());
    let cleared = rt.erase_continuity_capsules(&fence, "caps").unwrap();
    assert!(!cleared.replayed);
    assert!(
        rt.erase_continuity_capsules(&fence, "caps")
            .unwrap()
            .replayed
    );
}

#[test]
fn two_retirements_never_merge_old_skill_owners() {
    let store = support::empty_store_platform(support::host_test_profile());
    let a = mount(&store, false);
    seed(&a);
    let old = current(&a);
    let one = retire(&store, &a);
    recreate(&store, &one);
    let b = mount(&store, false);
    seed(&b);
    let new = current(&b);
    assert_ne!(old.locator, new.locator);
    let two = retire(&store, &b);
    let governor = mount(&store, true);
    let query = |id: SubjectRef| RetiredSubjectResidueInspectRequest {
        target: RetiredSubjectTarget::Incarnation(id),
        planes: ResidueSelection {
            runtime_skills: true,
            ..Default::default()
        },
    };
    let before = store
        .inspect_retired_subject_residue(&governor, &mut Host(true), query(one.clone()))
        .unwrap();
    assert_eq!(before.counts.runtime_skills, 1);
    let req = RetiredSubjectResidueEraseRequest {
        inspection: query(one.clone()),
        operation_id: "clean".into(),
        expected_authority: before.authority,
        result_incarnation: before.result_incarnation,
        expected_set_digest: before.set_digest,
        human_confirmation: None,
    };
    let done = store
        .erase_retired_subject_residue(&governor, &mut Host(true), req)
        .unwrap();
    assert_eq!(done.erased_counts.runtime_skills, 1);
    for (target, n) in [(one, 0), (two, 1)] {
        assert_eq!(
            store
                .inspect_retired_subject_residue(&governor, &mut Host(true), query(target))
                .unwrap()
                .counts
                .runtime_skills,
            n
        );
    }
}

#[cfg(feature = "sqlite-store")]
#[test]
fn deletes_retired_soul_and_evidence_preserving_replacement_across_restart() {
    let dir = std::env::temp_dir().join(format!(
        "bm-retire-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let config =
        StoreBackendConfig::sqlite(dir.join("memory.db"), support::host_test_profile()).unwrap();
    let open = || support::open_memory_store(config.clone()).unwrap();
    let (req, receipt) = {
        let store = open();
        let first = mount(&store, false);
        found(&first);
        first
            .write(sample(&first, "evidence:retired", 1, 120, None))
            .unwrap();
        let target = retire(&store, &first);
        recreate(&store, &target);
        let replacement = mount(&store, false);
        found(&replacement);
        replacement
            .write(sample(&replacement, "evidence:active", 1, 220, None))
            .unwrap();
        let governor = mount(&store, true);
        let q = RetiredSubjectResidueInspectRequest {
            target: RetiredSubjectTarget::Incarnation(target.clone()),
            planes: ResidueSelection {
                evidence: true,
                soul: true,
                ..Default::default()
            },
        };
        let before = store
            .inspect_retired_subject_residue(&governor, &mut Host(true), q.clone())
            .unwrap();
        assert_eq!((before.counts.souls, before.counts.evidence), (1, 1));
        let req = terminal_request(&target, &before, q.clone());
        let mut invalid = req.clone();
        invalid.human_confirmation = None;
        assert!(store
            .erase_retired_subject_residue(&governor, &mut Host(true), invalid)
            .is_err());
        let erased = store
            .erase_retired_subject_residue(&governor, &mut Host(true), req.clone())
            .unwrap();
        assert_eq!(erased.erased_counts, before.counts);
        let after = store
            .inspect_retired_subject_residue(&governor, &mut Host(true), q)
            .unwrap();
        assert_eq!(after.counts, ResidueCounts::default());
        (req, erased.receipt)
    };
    let report = MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(report.findings.is_empty(), "{report:?}");
    {
        let store = open();
        let governor = mount(&store, true);
        let retry = store
            .erase_retired_subject_residue(&governor, &mut Host(true), req)
            .unwrap();
        assert!(retry.replayed);
        assert_eq!(retry.receipt, receipt);
        let replacement = mount(&store, false);
        let view = replacement
            .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
                memory_space_id: replacement.memory_space_id().into(),
                document_ids: vec!["evidence:active".into()],
            })
            .unwrap();
        assert_eq!(view.documents[0].body, "Thermal probe: 220 C");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(feature = "sqlite-store")]
#[path = "retired_subject_erasure_contract/evidence_identity.rs"]
mod evidence_identity;
