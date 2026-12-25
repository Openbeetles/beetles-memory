use super::*;
use crate::{
    MemoryIdentity, MemoryPrivacyClass, MemoryScope, MemoryStoreHandle, PressureLevel, ProfileId,
    RuntimeResourceObservation, RuntimeResourceProbe, RuntimeResourceUnavailableReason,
    StoreBackendConfig,
};
use bm_core::skills::*;
use std::sync::Arc;

struct Probe;
impl RuntimeResourceProbe for Probe {
    fn probe(&self, now: u64) -> Result<RuntimeResourceObservation> {
        let mut observation = RuntimeResourceObservation::unavailable(
            now,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        );
        observation.unavailable_reason = None;
        observation.pressure = PressureLevel::Normal;
        observation.ttl_ms = 120_000;
        observation.internal_heap_free_bytes = Some(224 * 1024);
        observation.internal_heap_minimum_free_bytes = Some(160 * 1024);
        observation.internal_heap_largest_block_bytes = Some(128 * 1024);
        observation.psram_total_bytes = Some(16 * 1024 * 1024);
        observation.psram_free_bytes = Some(12 * 1024 * 1024);
        observation.psram_largest_block_bytes = Some(4 * 1024 * 1024);
        observation.storage_total_bytes = Some(16 * 1024 * 1024);
        observation.storage_available_bytes = Some(12 * 1024 * 1024);
        Ok(observation)
    }
}

fn mount(store: MemoryStoreHandle, id: &str) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .subject_id(id)
        .scope(MemoryScope::new("test", "same").unwrap())
        .store(store)
        .build()
        .unwrap()
}

fn seed(rt: &MemoryRuntime, scope: RuntimeSkillOwningScope) -> RuntimeSkillOwnerLocator {
    let _lease = rt.ensure_active_runtime_budget_lease().unwrap();
    let digest = format!("sha256:{}", "b".repeat(64));
    let privacy = match scope {
        RuntimeSkillOwningScope::SharedProgram => MemoryPrivacyClass::PublicRuntime,
        RuntimeSkillOwningScope::Subject { .. } => MemoryPrivacyClass::SharedWithSubject,
    };
    let record = RuntimeSkillOwnerRecord::build(
        rt.memory_space_id(),
        scope,
        RuntimeSkillCreationRef::TaskLearningPromotion {
            learning_id: "learn".into(),
            learning_digest: digest.clone(),
        },
        1,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability: RuntimeSkillApplicability::Global,
            triggers: vec![],
            constraints: vec![],
            premises: vec![],
            failure_modes: vec![],
            evidence_bindings: vec![RuntimeSkillEvidenceBinding {
                kind: RuntimeSkillEvidenceKind::TaskLearning,
                safe_ref: "learn".into(),
                source_digest: digest,
            }],
            projection_policy: RuntimeSkillProjectionPolicy {
                privacy_class: privacy,
                model_projection_allowed: true,
                require_all_mandatory_premises: true,
            },
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
        },
        RuntimeSkillProceduralContent {
            title: "sensor".into(),
            topic: "sensor".into(),
            summary: "check sensor".into(),
            procedure: "verify".into(),
        },
        RuntimeSkillLifecycle::created(100).unwrap(),
        privacy,
    )
    .unwrap();
    let locator = RuntimeSkillOwnerLocator::from_record(&record);
    let row = CompactEspStore::put_json_serialized(
        NS_RSKILL,
        &rt.skill_key(&locator).unwrap().1,
        &record,
    )
    .unwrap();
    rt.config
        .store
        .commit_records("seed", vec![row], vec![])
        .unwrap();
    locator
}

fn mounts() -> (MemoryRuntime, MemoryRuntime) {
    let profile = if cfg!(feature = "profile-esp-embedded-sdk") {
        ProfileId::EspEmbeddedSdk
    } else {
        ProfileId::EspStandaloneMemory
    };
    let store = MemoryStoreHandle::open_with_firmware_resource_probe(
        StoreBackendConfig::embedded(profile).unwrap(),
        Arc::new(Probe),
    )
    .unwrap();
    let mut registry =
        crate::SubjectRegistry::single_agent_default_with_subject("owner", "agent", None, "shared")
            .unwrap();
    registry
        .upsert_subject(crate::SubjectDescriptor::agent_persona("other", "Other"))
        .unwrap();
    store.initialize_subject_registry(registry).unwrap();
    let a = mount(store.clone(), "shared");
    let b = mount(store, "other");
    (a, b)
}

#[test]
fn compact_projection_attributes_equal_visible_skills_to_one_authorized_owner() {
    let (a, b) = mounts();
    let [private, shared] = a.skill_scopes();
    let original = seed(&a, private);
    let public = seed(&a, shared);
    let project = |runtime: &MemoryRuntime, binding| {
        runtime.project(crate::MemoryProjectionRequest {
            binding,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            user_query: "sensor".into(),
            system_max_len: 4096,
            recent_messages_limit: 2,
            pressure: PressureLevel::Normal,
            mode_input: Default::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
    };
    let turn = |id: &str| crate::ProceduralProjectionBindingV1::Turn { turn_id: id.into() };
    let preview = project(&a, crate::ProceduralProjectionBindingV1::Preview).expect("preview");
    assert_eq!(
        preview
            .provider_payload()
            .system_memory_block()
            .matches("(sensor): verify")
            .count(),
        1
    );
    let both = project(&a, turn("both")).expect("sign one of two equal blocks");
    let reports = both.report().procedural_delivery_reports();
    assert_eq!(reports.len(), 2);
    assert_ne!(reports[0].candidate_ref, reports[1].candidate_ref);
    assert!(reports.iter().all(|d| d.selected && d.matched));
    assert_eq!(
        both.provider_payload()
            .system_memory_block()
            .matches("(sensor): verify")
            .count(),
        1
    );
    let receipt = both.report().selection_receipt().unwrap();
    assert_eq!(receipt.runtime_skills.len(), 1);
    assert_eq!(both.report().audit().delivery_digest_candidate_count, 1);
    assert_eq!(both.report().audit().dropped_candidate_count, 1);
    assert!(!both.report().audit().truncated);
    assert_eq!(receipt.runtime_skills[0].locator, original);
    let duplicate = reports.iter().find(|d| !d.rendered).unwrap();
    assert_eq!(
        duplicate.drop_reasons.as_slice(),
        &[RuntimeSkillDeliveryDropReason::DuplicateProviderContent]
    );

    let shared_only = project(&b, turn("shared-only")).expect("sign public block only");
    let visible = shared_only.report().procedural_delivery_reports();
    assert_eq!(visible.len(), 1);
    assert!(visible[0].rendered);
    assert!(visible[0]
        .candidate_ref
        .starts_with("runtime_skill_projection_candidate:sha256:"));
    assert_ne!(visible[0].candidate_ref, duplicate.candidate_ref);
    assert!(shared_only
        .report()
        .governed_public_report()
        .validate_contract()
        .is_empty());
    assert_eq!(
        shared_only
            .report()
            .selection_receipt()
            .unwrap()
            .runtime_skills[0]
            .locator,
        public
    );

    a.edit_runtime_skill(RuntimeSkillEditRequest {
        locator: original,
        title: "meter".into(),
        topic: "sensor".into(),
        summary: "check sensor".into(),
        procedure: "verify".into(),
        edit_reason: "distinct equipment".into(),
        observed_at: 102,
    })
    .unwrap();
    let distinct = project(&a, turn("distinct")).expect("sign both distinct blocks");
    let block = distinct.provider_payload().system_memory_block();
    assert_eq!(distinct.report().audit().delivery_digest_candidate_count, 2);
    assert_eq!(distinct.report().audit().dropped_candidate_count, 0);
    assert!(block.contains("(sensor): verify") && block.contains("(meter): verify"));
    assert_eq!(
        distinct
            .report()
            .selection_receipt()
            .unwrap()
            .runtime_skills
            .len(),
        2
    );
}

#[test]
fn skill_revisions_are_bound_to_owner_and_do_not_alias_shared_program() {
    let (a, b) = mounts();
    let [private, shared] = a.skill_scopes();
    assert_ne!(
        a.skill_prefix(&private).unwrap(),
        a.skill_prefix(&shared).unwrap()
    );
    let original = seed(&a, private);
    let public = seed(&a, shared);
    let list = |owning_scope| RuntimeSkillListRequest {
        owning_scope,
        query: None,
        include_disabled: true,
        include_retired: true,
        limit: 8,
    };
    let own = a
        .list_runtime_skills(list(original.owning_scope().clone()))
        .unwrap();
    assert_eq!(own.total, Some(1));
    assert_eq!(own.skills[0].locator, original);
    let mut count_only = list(original.owning_scope().clone());
    count_only.limit = 0;
    let counts = a.list_runtime_skills(count_only).unwrap();
    assert_eq!(counts.runtime_skills, Some(1));
    assert!(counts.skills.is_empty());
    let published = b
        .list_runtime_skills(list(RuntimeSkillOwningScope::SharedProgram))
        .unwrap();
    assert_eq!(published.total, Some(1));
    assert_eq!(published.skills[0].locator, public);
    let edit = |locator| RuntimeSkillEditRequest {
        locator,
        title: "edited".into(),
        topic: "sensor".into(),
        summary: "edited".into(),
        procedure: "test".into(),
        edit_reason: "correction".into(),
        observed_at: 102,
    };
    let toggle = |locator| RuntimeSkillSetEnabledRequest {
        locator,
        enabled: false,
        observed_at: 103,
    };
    let retire = |locator| RuntimeSkillRetireRequest {
        locator,
        observed_at: 104,
    };
    let detail = |locator| RuntimeSkillDetailRequest { locator };
    assert!(b.get_runtime_skill(detail(original.clone())).is_err());
    assert!(b.edit_runtime_skill(edit(original.clone())).is_err());
    assert!(b
        .set_runtime_skill_enabled(toggle(original.clone()))
        .is_err());
    assert!(b.retire_runtime_skill(retire(original.clone())).is_err());
    assert!(a.edit_runtime_skill(edit(public.clone())).is_err());
    let edited = a
        .edit_runtime_skill(edit(original.clone()))
        .unwrap()
        .current_locator;
    assert_eq!(edited.owner_revision(), 2);
    assert!(a.get_runtime_skill(detail(original.clone())).is_err());
    assert!(a.retire_runtime_skill(retire(original)).is_err());
    assert_eq!(
        a.get_runtime_skill(detail(edited.clone()))
            .unwrap()
            .summary
            .title,
        "edited"
    );
    let disabled = a
        .set_runtime_skill_enabled(toggle(edited))
        .unwrap()
        .current_locator;
    assert!(
        !a.get_runtime_skill(detail(disabled.clone()))
            .unwrap()
            .summary
            .enabled
    );
    let retired = a
        .retire_runtime_skill(retire(disabled))
        .unwrap()
        .current_locator;
    assert_eq!(retired.owner_revision(), 4);
    assert_eq!(
        b.get_runtime_skill(detail(public)).unwrap().summary.title,
        "sensor"
    );
}

struct NoPsramProbe;
impl RuntimeResourceProbe for NoPsramProbe {
    fn probe(&self, now: u64) -> Result<RuntimeResourceObservation> {
        let mut o = RuntimeResourceObservation::unavailable(
            now,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        );
        o.unavailable_reason = None;
        o.pressure = PressureLevel::Normal;
        o.ttl_ms = 120_000;
        o.internal_heap_free_bytes = Some(224 * 1024);
        o.internal_heap_minimum_free_bytes = Some(160 * 1024);
        o.internal_heap_largest_block_bytes = Some(128 * 1024);
        o.storage_total_bytes = Some(16 * 1024 * 1024);
        o.storage_available_bytes = Some(12 * 1024 * 1024);
        Ok(o)
    }
}

struct FixedClock(u64);
impl crate::MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

fn esp_profile() -> ProfileId {
    if cfg!(feature = "profile-esp-embedded-sdk") {
        ProfileId::EspEmbeddedSdk
    } else {
        ProfileId::EspStandaloneMemory
    }
}

fn open_esp_store(with_psram: bool) -> MemoryStoreHandle {
    let probe: Arc<dyn RuntimeResourceProbe> = if with_psram {
        Arc::new(Probe)
    } else {
        Arc::new(NoPsramProbe)
    };
    let store = MemoryStoreHandle::open_with_firmware_resource_probe(
        StoreBackendConfig::embedded(esp_profile()).unwrap(),
        probe,
    )
    .unwrap();
    let registry =
        crate::SubjectRegistry::single_agent_default_with_subject("owner", "agent", None, "s1")
            .unwrap();
    store.initialize_subject_registry(registry).unwrap();
    store
}

#[allow(clippy::too_many_arguments)]
fn seed_custom(
    rt: &MemoryRuntime,
    scope: RuntimeSkillOwningScope,
    tag: &str,
    title: &str,
    procedure: &str,
    revision: u64,
    updated_at: u64,
    privacy: MemoryPrivacyClass,
    applicability: RuntimeSkillApplicability,
    premises: Vec<RuntimeSkillPremiseRequirement>,
) -> RuntimeSkillOwnerLocator {
    let _lease = rt.ensure_active_runtime_budget_lease().unwrap();
    let digest = format!(
        "sha256:{}",
        bm_core::compact_runtime::digest::digest_json_parts_hex(&[&"test-skill", &tag]).unwrap()
    );
    let mut lifecycle = RuntimeSkillLifecycle::created(updated_at).unwrap();
    lifecycle.updated_at = updated_at;
    let mut record = RuntimeSkillOwnerRecord::build(
        rt.memory_space_id(),
        scope,
        RuntimeSkillCreationRef::TaskLearningPromotion {
            learning_id: format!("learn-{tag}"),
            learning_digest: digest.clone(),
        },
        1,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability,
            triggers: vec![],
            constraints: vec![],
            premises,
            failure_modes: vec![],
            evidence_bindings: vec![RuntimeSkillEvidenceBinding {
                kind: RuntimeSkillEvidenceKind::TaskLearning,
                safe_ref: format!("learn-{tag}"),
                source_digest: digest,
            }],
            projection_policy: RuntimeSkillProjectionPolicy {
                privacy_class: privacy,
                model_projection_allowed: true,
                require_all_mandatory_premises: true,
            },
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
        },
        RuntimeSkillProceduralContent {
            title: title.into(),
            topic: title.into(),
            summary: format!("summary {title}"),
            procedure: procedure.into(),
        },
        lifecycle,
        privacy,
    )
    .unwrap();
    for step in 1..revision {
        record = record
            .revise_procedural_content(
                RuntimeSkillProceduralContent {
                    title: title.into(),
                    topic: title.into(),
                    summary: format!("summary {title} r{}", step + 1),
                    procedure: procedure.into(),
                },
                updated_at + step,
            )
            .unwrap();
    }
    let locator = RuntimeSkillOwnerLocator::from_record(&record);
    let row = CompactEspStore::put_json_serialized(
        NS_RSKILL,
        &rt.skill_key(&locator).unwrap().1,
        &record,
    )
    .unwrap();
    rt.config
        .store
        .commit_records(&format!("seed-{tag}"), vec![row], vec![])
        .unwrap();
    locator
}

fn proj_req(query: &str, turn_id: &str) -> crate::MemoryProjectionRequest {
    crate::MemoryProjectionRequest {
        binding: crate::ProceduralProjectionBindingV1::Turn {
            turn_id: turn_id.into(),
        },
        temporal_operation: crate::MemoryRecallTemporalOperation::Current,
        user_query: query.into(),
        system_max_len: 4096,
        recent_messages_limit: 2,
        pressure: PressureLevel::Normal,
        mode_input: Default::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    }
}

#[test]
fn esp_premise_evaluation_satisfies_and_blocks_missing_unsatisfied_and_expired() {
    use bm_core::memory::PremiseEvaluationDecision;
    let store = open_esp_store(true);
    let premises = vec![
        RuntimeSkillPremiseRequirement {
            premise: RuntimeSkillPremise::RegisteredCapability {
                capability_id: "cap.i2c".into(),
                version_constraint: RuntimeSkillVersionConstraint {
                    min_inclusive: Some(2),
                    max_exclusive: Some(5),
                },
            },
            required: true,
            valid_from: 100,
            valid_until: Some(800),
            privacy_class: MemoryPrivacyClass::SharedWithSubject,
            governed_evidence_refs: Vec::new(),
        },
        RuntimeSkillPremiseRequirement {
            premise: RuntimeSkillPremise::OpaquePresenceAttestation {
                handle_ref: "hw.bme280".into(),
            },
            required: true,
            valid_from: 100,
            valid_until: Some(800),
            privacy_class: MemoryPrivacyClass::SharedWithSubject,
            governed_evidence_refs: Vec::new(),
        },
    ];

    // 1. Satisfied + extra unrelated registered capabilities do not blow premise read budget.
    let rt_ok = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .subject_id("s1")
        .scope(MemoryScope::new("test", "p1").unwrap())
        .store(store.clone())
        .clock(Arc::new(FixedClock(500)))
        .runtime_skill_premise_observations(vec![
            RuntimeSkillPremiseObservation::RegisteredCapability {
                capability_id: "cap.i2c".into(),
                version: 3,
            },
            RuntimeSkillPremiseObservation::OpaquePresenceAttestation {
                handle_ref: "hw.bme280".into(),
                present: true,
            },
            RuntimeSkillPremiseObservation::RegisteredCapability {
                capability_id: "cap.ble".into(),
                version: 1,
            },
            RuntimeSkillPremiseObservation::RegisteredCapability {
                capability_id: "cap.wifi".into(),
                version: 1,
            },
        ])
        .build()
        .unwrap();
    let loc = seed_custom(
        &rt_ok,
        rt_ok.skill_scopes()[0].clone(),
        "a",
        "thermostat",
        "read bme280",
        1,
        200,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        premises,
    );
    let rec_rep = rt_ok
        .recall(crate::MemoryRecallRequest {
            query: "thermostat".into(),
            limit: 4,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert_eq!(rec_rep.procedural_delivery_reports.len(), 1);
    assert!(rec_rep.procedural_delivery_reports[0].selected);
    let pub_r = rec_rep.governed_public_report.as_ref().unwrap();
    assert!(pub_r.validate_contract().is_empty());
    assert_eq!(pub_r.premise().required_failure_count(), 0);
    assert_eq!(
        pub_r
            .premise()
            .decision_counts()
            .get(&PremiseEvaluationDecision::Satisfied),
        Some(&2)
    );
    let proj_ok = rt_ok.project(proj_req("thermostat", "t-ok")).unwrap();
    assert!(proj_ok
        .provider_payload()
        .system_memory_block()
        .contains("read bme280"));
    assert_eq!(
        proj_ok.report().selection_receipt().unwrap().runtime_skills[0].locator,
        loc
    );

    // 2. Missing, unsatisfied version/presence, and expired attestation all block cleanly.
    for (label, obs, now, expected_decision) in [
        (
            "missing",
            vec![],
            500u64,
            PremiseEvaluationDecision::Unknown,
        ),
        (
            "unsatisfied",
            vec![
                RuntimeSkillPremiseObservation::RegisteredCapability {
                    capability_id: "cap.i2c".into(),
                    version: 9,
                },
                RuntimeSkillPremiseObservation::OpaquePresenceAttestation {
                    handle_ref: "hw.bme280".into(),
                    present: false,
                },
            ],
            500,
            PremiseEvaluationDecision::Unsatisfied,
        ),
        (
            "expired",
            vec![
                RuntimeSkillPremiseObservation::RegisteredCapability {
                    capability_id: "cap.i2c".into(),
                    version: 3,
                },
                RuntimeSkillPremiseObservation::OpaquePresenceAttestation {
                    handle_ref: "hw.bme280".into(),
                    present: true,
                },
            ],
            900,
            PremiseEvaluationDecision::Expired,
        ),
    ] {
        let rt = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent", "owner").unwrap())
            .subject_id("s1")
            .scope(MemoryScope::new("test", "p1").unwrap())
            .store(store.clone())
            .clock(Arc::new(FixedClock(now)))
            .runtime_skill_premise_observations(obs)
            .build()
            .unwrap();
        let out = rt.project(proj_req("thermostat", label)).unwrap();
        assert!(
            !out.provider_payload()
                .system_memory_block()
                .contains("read bme280"),
            "{label}"
        );
        assert!(out
            .report()
            .selection_receipt()
            .unwrap()
            .runtime_skills
            .is_empty());
        let delivery = out.report().procedural_delivery_reports();
        assert_eq!(delivery.len(), 1, "{label}");
        assert!(!delivery[0].selected && !delivery[0].rendered, "{label}");
        assert!(
            delivery[0]
                .drop_reasons
                .contains(&RuntimeSkillDeliveryDropReason::RequiredPremiseBlocked),
            "{label}"
        );
        let pub_p = out.report().governed_public_report();
        assert!(pub_p.validate_contract().is_empty(), "{label}");
        assert!(pub_p.premise().required_failure_count() >= 1, "{label}");
        assert!(
            *pub_p
                .premise()
                .decision_counts()
                .get(&expected_decision)
                .unwrap_or(&0)
                >= 1,
            "{label}"
        );
    }
}

#[test]
fn esp_builder_validates_observations_and_enforces_device_applicability() {
    use bm_core::memory::{
        GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
    };
    let store = open_esp_store(true);
    let base = || {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent", "owner").unwrap())
            .subject_id("s1")
            .scope(MemoryScope::new("test", "dev").unwrap())
            .store(store.clone())
    };
    let ev_ref = GovernedOwnerRevisionRef {
        owner_ref: GovernedMemoryOwnerRef {
            owner_plane: GovernedMemoryOwnerPlane::EvidenceDocument,
            owner_id: "ev-1".into(),
        },
        owner_revision: 1,
    };
    assert!(base()
        .runtime_skill_premise_observations(vec![
            RuntimeSkillPremiseObservation::GovernedEnvironmentEvidence {
                evidence_revision_ref: ev_ref,
                present: true,
            },
        ])
        .build()
        .is_err());
    assert!(base()
        .runtime_skill_premise_observations(vec![
            RuntimeSkillPremiseObservation::RegisteredCapability {
                capability_id: "cap.i2c".into(),
                version: 0,
            },
        ])
        .build()
        .is_err());
    assert!(base()
        .runtime_skill_premise_observations(vec![
            RuntimeSkillPremiseObservation::RegisteredCapability {
                capability_id: "cap.i2c".into(),
                version: 1,
            },
            RuntimeSkillPremiseObservation::RegisteredCapability {
                capability_id: "cap.i2c".into(),
                version: 2,
            },
        ])
        .build()
        .is_err());
    assert!(base()
        .runtime_skill_applicability_context(RuntimeSkillApplicabilityContext {
            targets: vec![
                RuntimeSkillApplicabilityTarget::Device {
                    device_id: "dev-z".into(),
                },
                RuntimeSkillApplicabilityTarget::Device {
                    device_id: "dev-a".into(),
                },
            ],
        })
        .build()
        .is_err());

    let rt_match = base()
        .runtime_skill_applicability_context(
            RuntimeSkillApplicabilityContext::try_new(vec![
                RuntimeSkillApplicabilityTarget::Device {
                    device_id: "esp32s3-kitchen".into(),
                },
            ])
            .unwrap(),
        )
        .build()
        .unwrap();
    let rt_miss = base()
        .runtime_skill_applicability_context(
            RuntimeSkillApplicabilityContext::try_new(vec![
                RuntimeSkillApplicabilityTarget::Device {
                    device_id: "esp32s3-garage".into(),
                },
            ])
            .unwrap(),
        )
        .build()
        .unwrap();
    seed_custom(
        &rt_match,
        rt_match.skill_scopes()[0].clone(),
        "d",
        "kettle",
        "boil water",
        1,
        300,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::try_all_of(vec![RuntimeSkillApplicabilityTarget::Device {
            device_id: "esp32s3-kitchen".into(),
        }])
        .unwrap(),
        vec![],
    );
    assert!(rt_match
        .project(proj_req("kettle", "t-dev-hit"))
        .unwrap()
        .provider_payload()
        .system_memory_block()
        .contains("boil water"));
    let missed = rt_miss.project(proj_req("kettle", "t-dev-miss")).unwrap();
    assert!(!missed
        .provider_payload()
        .system_memory_block()
        .contains("boil water"));
    assert!(missed.report().procedural_delivery_reports()[0]
        .drop_reasons
        .contains(&RuntimeSkillDeliveryDropReason::ApplicabilityBlocked));
}

#[test]
fn esp_budget_lineage_no_psram_privacy_empty_query_and_deep_source_never_brick() {
    use bm_core::memory::{
        GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
        PremiseTypedSource,
    };

    // A. Exceeding max_procedural_candidates + deep revision (rev 5) + edit cap + disable/retire.
    let store = open_esp_store(true);
    let rt = mount(store, "s1");
    let max_cand = rt
        .runtime_budget()
        .governed_state_budget
        .max_procedural_candidates;
    let scope = rt.skill_scopes()[0].clone();
    for i in 0..(max_cand + 2) {
        seed_custom(
            &rt,
            scope.clone(),
            &format!("cand-{i}"),
            "pump",
            &format!("pump-step-{i}"),
            1,
            100 + i as u64,
            MemoryPrivacyClass::SharedWithSubject,
            RuntimeSkillApplicability::Global,
            vec![],
        );
    }
    // Pre-existing rev-5 skill must be BudgetBlocked without bricking recall/project.
    seed_custom(
        &rt,
        scope.clone(),
        "z",
        "pump",
        "too-deep-rev5",
        5,
        999,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    // PrivateGarden skill + deep-source desktop premise skill.
    seed_custom(
        &rt,
        scope.clone(),
        "p",
        "pump",
        "SECRET_GARDEN_SENTINEL",
        1,
        998,
        MemoryPrivacyClass::PrivateGarden,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    let deep_ref = GovernedOwnerRevisionRef {
        owner_ref: GovernedMemoryOwnerRef {
            owner_plane: GovernedMemoryOwnerPlane::EvidenceDocument,
            owner_id: "ev-desktop".into(),
        },
        owner_revision: 1,
    };
    seed_custom(
        &rt,
        scope,
        "g",
        "pump",
        "desktop-deep-premise",
        1,
        997,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![RuntimeSkillPremiseRequirement {
            premise: RuntimeSkillPremise::GovernedEnvironmentEvidence {
                evidence_revision_ref: deep_ref,
            },
            required: true,
            valid_from: 100,
            valid_until: None,
            privacy_class: MemoryPrivacyClass::SharedWithSubject,
            governed_evidence_refs: Vec::new(),
        }],
    );

    let out = rt.project(proj_req("pump", "t-cap")).unwrap();
    let block = out.provider_payload().system_memory_block();
    assert!(!block.contains("SECRET_GARDEN_SENTINEL"));
    assert!(!block.contains("too-deep-rev5"));
    assert!(!block.contains("desktop-deep-premise"));
    assert_eq!(out.report().procedural_delivery_reports().len(), max_cand);
    let pub_r = out.report().governed_public_report();
    assert!(pub_r.validate_contract().is_empty());
    assert_eq!(pub_r.privacy_suppression_count(), 1);
    assert_eq!(pub_r.profile_suppression_count(), 1);
    assert_eq!(pub_r.budget_suppression_count(), 3); // 2 overflow + 1 rev-5
    assert_eq!(
        pub_r
            .premise()
            .source_counts()
            .get(&PremiseTypedSource::GovernedEnvironmentEvidence),
        Some(&0)
    );

    // Empty and punctuation-only queries return empty delivery without error.
    for empty_q in ["", "   ", "!!!..."] {
        let e = rt.project(proj_req(empty_q, "t-empty")).unwrap();
        assert!(e.report().procedural_delivery_reports().is_empty());
    }

    // B. No-PSRAM ESP32 (max_candidates=1, max_lineage=1): never bricks & allows disable/retire!
    let store_np = open_esp_store(false);
    let rt_np = mount(store_np, "s1");
    let scope_np = rt_np.skill_scopes()[0].clone();
    let loc1 = seed_custom(
        &rt_np,
        scope_np.clone(),
        "x",
        "fan",
        "fan-v1",
        1,
        100,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    seed_custom(
        &rt_np,
        scope_np,
        "y",
        "fan",
        "fan-v2-deep",
        2,
        200,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    let np_out = rt_np.project(proj_req("fan", "t-np")).unwrap();
    assert!(np_out
        .provider_payload()
        .system_memory_block()
        .contains("fan-v1"));
    assert!(!np_out
        .provider_payload()
        .system_memory_block()
        .contains("fan-v2-deep"));
    assert!(np_out
        .report()
        .governed_public_report()
        .validate_contract()
        .is_empty());
    // Disabling & retiring on no-PSRAM depth-1 ESP32 must NEVER be blocked!
    let disabled = rt_np
        .set_runtime_skill_enabled(RuntimeSkillSetEnabledRequest {
            locator: loc1,
            enabled: false,
            observed_at: 210,
        })
        .unwrap()
        .current_locator;
    let retired = rt_np
        .retire_runtime_skill(RuntimeSkillRetireRequest {
            locator: disabled,
            observed_at: 220,
        })
        .unwrap()
        .current_locator;
    assert_eq!(retired.owner_revision(), 3);
    // Content edits past dynamic lineage depth (1 on no-PSRAM ESP32) are rejected immediately.
    let loc_rev1_edit = seed_custom(
        &rt_np,
        rt_np.skill_scopes()[0].clone(),
        "v",
        "cap1",
        "body1",
        1,
        240,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    assert!(rt_np
        .edit_runtime_skill(RuntimeSkillEditRequest {
            locator: loc_rev1_edit,
            title: "cap2".into(),
            topic: "cap1".into(),
            summary: "s".into(),
            procedure: "p".into(),
            edit_reason: "over dynamic no-psram lineage cap".into(),
            observed_at: 245,
        })
        .is_err());
    // Content edits past depth 4 are also rejected.
    let loc_rev4 = seed_custom(
        &rt_np,
        rt_np.skill_scopes()[0].clone(),
        "w",
        "cap4",
        "body4",
        4,
        250,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    assert!(rt_np
        .edit_runtime_skill(RuntimeSkillEditRequest {
            locator: loc_rev4,
            title: "cap5".into(),
            topic: "cap4".into(),
            summary: "s".into(),
            procedure: "p".into(),
            edit_reason: "over static cap".into(),
            observed_at: 260,
        })
        .is_err());
}

#[test]
fn esp_guard_c_active_skills_never_starved_by_newer_retired_or_disabled_tombstones() {
    let store = open_esp_store(true);
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .subject_id("s1")
        .scope(MemoryScope::new("test", "starve").unwrap())
        .store(store)
        .clock(Arc::new(FixedClock(400)))
        .build()
        .unwrap();
    let scope = rt.skill_scopes()[0].clone();
    // Seed 4 older active skills (updated_at 100..103).
    for (idx, tag) in ["a", "b", "c", "d"].iter().enumerate() {
        seed_custom(
            &rt,
            scope.clone(),
            tag,
            "thermostat",
            &format!("live body {tag}"),
            1,
            100 + idx as u64,
            MemoryPrivacyClass::SharedWithSubject,
            RuntimeSkillApplicability::Global,
            vec![],
        );
    }
    // Seed 4 skills and disable/retire them at much newer timestamps (300..303).
    for (idx, tag) in ["e", "f", "g", "h"].iter().enumerate() {
        let loc = seed_custom(
            &rt,
            scope.clone(),
            tag,
            "thermostat",
            &format!("dead body {tag}"),
            1,
            200 + idx as u64,
            MemoryPrivacyClass::SharedWithSubject,
            RuntimeSkillApplicability::Global,
            vec![],
        );
        if idx % 2 == 0 {
            rt.set_runtime_skill_enabled(RuntimeSkillSetEnabledRequest {
                locator: loc,
                enabled: false,
                observed_at: 300 + idx as u64,
            })
            .unwrap();
        } else {
            rt.retire_runtime_skill(RuntimeSkillRetireRequest {
                locator: loc,
                observed_at: 300 + idx as u64,
            })
            .unwrap();
        }
    }
    let rec = rt
        .recall(crate::MemoryRecallRequest {
            query: "thermostat".into(),
            limit: 4,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert_eq!(rec.procedural_delivery_reports.len(), 4);
    assert!(
        rec.procedural_delivery_reports
            .iter()
            .all(|item| item.selected),
        "active skills must never be starved by newer disabled/retired tombstones: {:?}",
        rec.procedural_delivery_reports
    );

    // Re-enabling past dynamic lineage depth (4 on PSRAM ESP32) is rejected, while disabling/retiring stays unblocked.
    let loc_rev3 = seed_custom(
        &rt,
        scope,
        "z",
        "cap",
        "body",
        3,
        350,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    let loc_rev4_disabled = rt
        .set_runtime_skill_enabled(RuntimeSkillSetEnabledRequest {
            locator: loc_rev3,
            enabled: false,
            observed_at: 360,
        })
        .unwrap()
        .current_locator;
    assert_eq!(loc_rev4_disabled.owner_revision(), 4);
    assert!(rt
        .set_runtime_skill_enabled(RuntimeSkillSetEnabledRequest {
            locator: loc_rev4_disabled.clone(),
            enabled: true,
            observed_at: 370,
        })
        .is_err());
    let retired_rev5 = rt
        .retire_runtime_skill(RuntimeSkillRetireRequest {
            locator: loc_rev4_disabled,
            observed_at: 380,
        })
        .unwrap()
        .current_locator;
    assert_eq!(retired_rev5.owner_revision(), 5);
}

#[test]
fn esp_guard_c_older_query_matching_skills_are_not_starved_by_newer_unrelated_skills() {
    // 1. No-PSRAM ESP32 (`max_procedural_candidates == 1`): older matching skill must still win.
    let store_np = open_esp_store(false);
    let rt_np = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .subject_id("s1")
        .scope(MemoryScope::new("test", "no-psram-starve").unwrap())
        .store(store_np)
        .clock(Arc::new(FixedClock(500)))
        .build()
        .unwrap();
    let scope_np = rt_np.skill_scopes()[0].clone();
    seed_custom(
        &rt_np,
        scope_np.clone(),
        "old-thermo",
        "thermostat",
        "calibrate thermostat setpoint",
        1,
        100,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    seed_custom(
        &rt_np,
        scope_np,
        "new-wifi",
        "wifi",
        "reconnect wifi ssid",
        1,
        200,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    let np_rec = rt_np
        .recall(crate::MemoryRecallRequest {
            query: "thermostat".into(),
            limit: 4,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(
        np_rec
            .procedural_delivery_reports
            .iter()
            .any(|item| item.selected),
        "older matching skill must not be starved on no-PSRAM ESP32: {:?}",
        np_rec.procedural_delivery_reports
    );
    let np_proj = rt_np
        .project(proj_req("thermostat", "t-np-starve"))
        .unwrap();
    assert!(np_proj
        .provider_payload()
        .system_memory_block()
        .contains("calibrate thermostat setpoint"));

    // 2. PSRAM ESP32 (`max_procedural_candidates == 4`): oldest matching skill among 6 active skills must win.
    let store_ps = open_esp_store(true);
    let rt_ps = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .subject_id("s1")
        .scope(MemoryScope::new("test", "psram-starve").unwrap())
        .store(store_ps)
        .clock(Arc::new(FixedClock(500)))
        .build()
        .unwrap();
    let scope_ps = rt_ps.skill_scopes()[0].clone();
    seed_custom(
        &rt_ps,
        scope_ps.clone(),
        "oldest-target",
        "thermostat",
        "thermostat calibration steps",
        1,
        100,
        MemoryPrivacyClass::SharedWithSubject,
        RuntimeSkillApplicability::Global,
        vec![],
    );
    for (idx, topic) in ["wifi", "ble", "audio", "camera", "battery"]
        .iter()
        .enumerate()
    {
        seed_custom(
            &rt_ps,
            scope_ps.clone(),
            &format!("newer-{idx}"),
            topic,
            &format!("procedure for {topic}"),
            1,
            200 + idx as u64,
            MemoryPrivacyClass::SharedWithSubject,
            RuntimeSkillApplicability::Global,
            vec![],
        );
    }
    let ps_rec = rt_ps
        .recall(crate::MemoryRecallRequest {
            query: "thermostat".into(),
            limit: 4,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(
        ps_rec
            .procedural_delivery_reports
            .iter()
            .any(|item| item.selected),
        "oldest matching skill among 6 active skills must not be starved on PSRAM ESP32: {:?}",
        ps_rec.procedural_delivery_reports
    );
    let ps_proj = rt_ps
        .project(proj_req("thermostat", "t-ps-starve"))
        .unwrap();
    assert!(ps_proj
        .provider_payload()
        .system_memory_block()
        .contains("thermostat calibration steps"));
}
