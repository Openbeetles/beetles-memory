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
    assert_eq!(visible[0].candidate_ref, duplicate.candidate_ref);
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
