#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bm_core::memory::{
    governed_evidence_document_content_digest, plan_governed_evidence_document_upsert,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedOwnerRevisionRef,
    GovernedOwnerTermination, LongTermControlOperation, LongTermMemoryConfidence,
    LongTermMemoryFreshness, LongTermMemoryGovernedContent, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemoryRetainedRevisionDigest, LongTermMemorySourceScope,
    LongTermMemorySourceType, LongTermMemoryStaleHint, LongTermMemoryVersionOrigin,
    LongTermMemoryVersionTransitionBinding, MemoryEvidenceAuthority, MemoryPrivacyClass,
    LONG_TERM_CONTROL_SCHEMA_VERSION,
};
use bm_core::skills::{
    RuntimeSkillApplicability, RuntimeSkillCapabilityAffinity, RuntimeSkillCreationRef,
    RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind, RuntimeSkillFailureMode,
    RuntimeSkillIntrinsicContract, RuntimeSkillLifecycle, RuntimeSkillPremise,
    RuntimeSkillPremiseRequirement, RuntimeSkillProceduralContent, RuntimeSkillProjectionPolicy,
    RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
};

use super::*;
use crate::store_internal::transaction::{
    StoreBoundedKnownBlobRead, StoreBoundedKnownJsonRead, StoreImmutableReadSession,
};

struct CountingSession {
    json_calls: Arc<Mutex<usize>>,
    blob_calls: Arc<Mutex<usize>>,
}

struct JsonMapSession {
    json: BTreeMap<(String, String), serde_json::Value>,
}

struct RecordedJsonMapSession {
    source: JsonMapSession,
    read: crate::store_internal::transaction::StoreReadSessionState,
}

impl StoreImmutableReadSession for RecordedJsonMapSession {
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        self.source
            .read_json_known_keys(addresses)?
            .into_iter()
            .map(|value| {
                self.read
                    .record_json(&value.namespace, &value.key, value.value)
            })
            .collect()
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        self.source
            .read_blob_known_keys(addresses)?
            .into_iter()
            .map(|value| {
                self.read
                    .record_blob(&value.namespace, &value.key, value.value)
            })
            .collect()
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        self.read.receipt()
    }
}

impl StoreImmutableReadSession for JsonMapSession {
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        Ok(addresses
            .iter()
            .map(|(namespace, key)| StoreBoundedKnownJsonRead {
                namespace: namespace.clone(),
                key: key.clone(),
                value: self.json.get(&(namespace.clone(), key.clone())).cloned(),
            })
            .collect())
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        Ok(addresses
            .iter()
            .map(|(namespace, key)| StoreBoundedKnownBlobRead {
                namespace: namespace.clone(),
                key: key.clone(),
                value: None,
            })
            .collect())
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        Ok(StoreReadReceipt::default())
    }
}

fn agent_tool_scope_fixture() -> (
    AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceScopeManifestV1,
    JsonMapSession,
) {
    use crate::store_internal::schema::*;
    use crate::*;
    use bm_core::memory::*;
    struct Clock;
    impl MemoryClock for Clock {
        fn now_secs(&self) -> u64 {
            100
        }
    }
    #[cfg(target_os = "macos")]
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    #[cfg(target_os = "linux")]
    let profile = ProfileId::DesktopLinuxEmbeddedSdk;
    #[cfg(target_os = "windows")]
    let profile = ProfileId::DesktopWindowsEmbeddedSdk;
    let platform =
        super::super::StorePlatform::open(StoreBackendConfig::in_memory(profile).unwrap()).unwrap();
    let registry = AgentToolRegistrySnapshot::compact(
        "read-tools",
        "host",
        vec![AgentToolDescriptor::compact(
            "search",
            "Search",
            "schema-v1",
        )],
        100,
    );
    let identity = MemoryIdentity::new("read-agent", "read-owner").unwrap();
    let scope = MemoryScope::new("sdk.direct", "read-chat").unwrap();
    let build = |scoped| {
        MemoryRuntime::builder()
            .identity(identity.clone())
            .scope(scope.clone())
            .scoped_runtime(scoped)
            .store(MemoryStoreHandle::from_platform(platform.clone()))
            .clock(Arc::new(Clock))
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .agent_tool_registry(registry.clone())
            .build()
            .unwrap()
    };
    let mounted =
        SubjectScopedRuntime::single_agent_default("read-owner", "read-agent", None).unwrap();
    let memory = build(mounted.clone());
    let mut governing = mounted;
    governing.actor_subject_id = system_governor_subject_id("read-owner");
    let governor = build(governing);
    let registered = governor
        .control_procedural_producer(MemoryProceduralProducerControlRequest {
            operation_id: "read-fixture-register".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec: ProceduralProducerSpecV1 {
                method_evaluators: Vec::new(),
                binding_id: "read-witness".into(),
                scope: ProceduralProducerScopeV1 {
                    memory_space_id: memory.memory_space_id().into(),
                    mounted_subject_id: memory.subject_id().into(),
                    channel_id: "sdk.direct".into(),
                    chat_id: "read-chat".into(),
                },
                principal: ProceduralProducerPrincipalV1::LocalCapability {
                    capability_id: "read-fixture-executor".into(),
                },
                source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
                claims: ProceduralProducerClaimsV1 {
                    method_learning_materials: false,
                    method_adoptions: false,
                    method_task_evaluations: false,
                    execution_facts: true,
                    method_declarations: false,
                    usage_feedback: false,
                    source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
                },
                tools: vec![ProceduralProducerToolV1 {
                    registry_ref: registry.registry_ref(),
                    tool_id: "search".into(),
                    schema_fingerprint: "schema-v1".into(),
                }],
                source_config_ref: "synthetic-read-fixture".into(),
            },
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let finalized = memory
        .finalize_turn_with_procedural_evidence(
            &capability,
            MemoryTurnFinalizeRequest {
                turn: CanonicalTurnDelta {
                    turn_id: "read-source".into(),
                    conversation: ConversationScope {
                        channel: "sdk.direct".into(),
                        chat_id: "read-chat".into(),
                        conversation_id: Some("read-chat".into()),
                    },
                    subject: memory.subject_id().into(),
                    delivery_status: MemoryTurnDeliveryStatus::Delivered,
                    source: MemoryTurnSource {
                        ingress: IngressKind::User,
                        channel: "sdk.direct".into(),
                        provider: None,
                        protocol: MemoryTurnProtocol::Native,
                        endpoint: None,
                        model_alias: None,
                        model_resolved: None,
                        request_id: None,
                        client_conversation_hint: None,
                    },
                    actor: None,
                    input_messages: vec![TranscriptInputMessage::user("Synthetic search")],
                    assistant_messages: vec![
                        bm_core::memory::TranscriptAssistantMessage::complete(
                            TranscriptInputMessage::assistant("Synthetic result"),
                        ),
                    ],
                    tool_observations: vec![ToolObservationDigest {
                        observation_id: "read-observation".into(),
                        call_id: "read-call".into(),
                        tool_name: "search".into(),
                        summary: "Synthetic result".into(),
                        external_content: false,
                    }],
                    external_content_used: false,
                    candidate_ids: vec![],
                },
                learning: PostTurnLearningInputV3 {
                    method_learning_inputs: Vec::new(),
                    method_adoptions: Vec::new(),
                    method_task_evaluations: Vec::new(),
                    tool_call_count: 1,
                    agent_tool_feedback: vec![AgentToolUsageFeedbackV3 {
                        registry_ref: registry.registry_ref(),
                        tool_id: "search".into(),
                        schema_fingerprint: "schema-v1".into(),
                        execution_facts: vec![ToolExecutionFactV1 {
                            observation_id: "read-observation".into(),
                            call_id: "read-call".into(),
                            outcome: ToolExecutionOutcome::Succeeded,
                            source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                            started_at: Some(100),
                            completed_at: Some(100),
                        }],
                        method_evidence: vec![],
                    }],
                    ..PostTurnLearningInputV3::empty()
                },
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            },
        )
        .unwrap();
    let job = memory
        .claim_due_procedural_feedback_job(
            &finalized.procedural_learning.job_id.unwrap(),
            "read-worker",
            160,
        )
        .unwrap();
    memory
        .run_claimed_procedural_feedback_job(&job, "read-worker")
        .unwrap();
    let first = |namespace| {
        platform
            .read_json_namespace(namespace)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .value
    };
    let material =
        bm_core::compact_runtime::json::from_value(first(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE))
            .unwrap();
    let head =
        bm_core::compact_runtime::json::from_value(first(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE))
            .unwrap();
    let manifest = bm_core::compact_runtime::json::from_value(first(
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    ))
    .unwrap();
    // The map session only instruments reads. All owner, ledger, root and
    // receipt records above came from the actual sealed intake transaction.
    let json = store_json_namespaces()
        .flat_map(|namespace| platform.read_json_namespace(namespace).unwrap())
        .map(|document| ((document.namespace, document.key), document.value))
        .collect();
    (material, head, manifest, JsonMapSession { json })
}

#[test]
fn agent_tool_scope_materializes_exact_owner_history_in_the_read_receipt() {
    let (material, head, _, session) = agent_tool_scope_fixture();
    let mut context = RecallImmutableReadContext::new(Box::new(RecordedJsonMapSession {
        source: session,
        read: crate::store_internal::transaction::StoreReadSessionState::new(
            crate::StoreCapacityBudget::full(),
        ),
    }));
    context
        .materialize_agent_tool_experience_scope(
            &material.memory_space_id,
            &material.owning_scope,
            8,
            4,
            None,
        )
        .unwrap();
    let cached = context.cached_address_counts();
    context
        .materialize_agent_tool_experience_scope(
            &material.memory_space_id,
            &material.owning_scope,
            1,
            1,
            None,
        )
        .unwrap();
    assert_eq!(
        context.cached_address_counts(),
        cached,
        "same anchor reuses the verified read set"
    );
    assert!(
        context
            .materialize_agent_tool_experience_scope(
                &material.memory_space_id,
                &material.owning_scope,
                8,
                4,
                Some(100)
            )
            .is_err(),
        "a scope cache cannot silently reuse a different temporal operation"
    );
    let view = context.take_materialized_view();
    let closure = view
        .agent_tool_experience_scope(&material.memory_space_id, &material.owning_scope)
        .unwrap();
    assert_eq!(closure.heads.as_slice(), &[head]);
    assert_eq!(
        closure
            .owners()
            .iter()
            .filter_map(|owner| owner.material())
            .collect::<Vec<_>>(),
        vec![&material]
    );
    assert!(!view
        .json_docs::<ProceduralFeedbackApplicationLedgerV3>(
            super::super::schema::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE
        )
        .unwrap()
        .is_empty());
    assert!(context.finish().unwrap().1.read_set_exact);
}

#[test]
fn agent_tool_scope_other_subject_only_reads_its_absent_manifest() {
    let (material, _, _, session) = agent_tool_scope_fixture();
    let mut context = RecallImmutableReadContext::new(Box::new(session));
    let scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: "agent-b".into(),
    };
    context
        .materialize_agent_tool_experience_scope(&material.memory_space_id, &scope, 8, 4, None)
        .unwrap();
    context
        .materialize_agent_tool_experience_scope(&material.memory_space_id, &scope, 8, 4, None)
        .unwrap();
    assert!(
        context
            .json_observations
            .keys()
            .all(|(namespace, _)| matches!(
                namespace.as_str(),
                super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                    | super::super::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE
                    | super::super::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
            )),
        "another subject cannot read any owner body or evidence"
    );
    let view = context.take_materialized_view();
    let closure = view
        .agent_tool_experience_scope(&material.memory_space_id, &scope)
        .unwrap();
    assert!(closure.heads.is_empty());
    assert!(closure.owners().is_empty());
}

#[test]
fn agent_tool_scope_rejects_noncanonical_identity_before_any_read() {
    let (_, _, _, session) = agent_tool_scope_fixture();
    let mut context = RecallImmutableReadContext::new(Box::new(session));
    let scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: " agent-a".into(),
    };
    assert!(context
        .materialize_agent_tool_experience_scope("space-1", &scope, 8, 4, None)
        .is_err());
    assert_eq!(context.cached_address_counts(), (0, 0));
}

#[test]
fn agent_tool_scope_rejects_redirected_manifest_before_reading_any_head() {
    use crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE;
    let (_, _, manifest, mut session) = agent_tool_scope_fixture();
    let mut bindings = manifest.bindings.clone();
    bindings[0].head_key = "outside-scope-head".into();
    let redirected = AgentToolExperienceScopeManifestV1::build(
        1,
        &manifest.memory_space_id,
        manifest.owning_scope.clone(),
        bindings,
        8,
    )
    .unwrap();
    session.json.insert(
        (
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
            manifest.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(redirected).unwrap(),
    );
    let mut context = RecallImmutableReadContext::new(Box::new(session));
    assert!(context
        .materialize_agent_tool_experience_scope(
            &manifest.memory_space_id,
            &manifest.owning_scope,
            8,
            4,
            None
        )
        .is_err());
    assert!(!context
        .json_observations
        .keys()
        .any(|(namespace, _)| namespace
            == super::super::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE));
}

#[test]
fn agent_tool_scope_missing_bound_material_fails_closed() {
    use crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE;
    let (material, _, _, mut session) = agent_tool_scope_fixture();
    session.json.remove(&(
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
        material.physical_key,
    ));
    let mut context = RecallImmutableReadContext::new(Box::new(session));
    assert!(context
        .materialize_agent_tool_experience_scope(
            &material.memory_space_id,
            &material.owning_scope,
            8,
            4,
            None
        )
        .is_err());
    assert!(context
        .take_materialized_view()
        .agent_tool_experience_scope(&material.memory_space_id, &material.owning_scope)
        .is_none());
}

#[test]
fn agent_tool_scope_tombstone_never_reads_retained_material() {
    use crate::store_internal::schema::{
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    };
    use bm_core::skills::AgentToolExperienceHeadBindingV1;
    let (material, mut head, _, mut session) = agent_tool_scope_fixture();
    head.state = AgentToolExperienceHeadStateV3::Tombstoned;
    head.content_digest = head.canonical_content_digest().unwrap();
    let manifest = AgentToolExperienceScopeManifestV1::build(
        2,
        &material.memory_space_id,
        material.owning_scope.clone(),
        vec![AgentToolExperienceHeadBindingV1::from_head(&head).unwrap()],
        8,
    )
    .unwrap();
    session.json.insert(
        (
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
            head.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(&head).unwrap(),
    );
    session.json.insert(
        (
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
            manifest.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(&manifest).unwrap(),
    );
    let mut context = RecallImmutableReadContext::new(Box::new(session));
    context
        .materialize_agent_tool_experience_scope(
            &material.memory_space_id,
            &material.owning_scope,
            8,
            4,
            None,
        )
        .unwrap();
    assert!(!context.json_observations.contains_key(&(
        super::super::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
        material.physical_key.clone()
    )));
    let view = context.take_materialized_view();
    let closure = view
        .agent_tool_experience_scope(&material.memory_space_id, &material.owning_scope)
        .unwrap();
    assert_eq!(closure.heads.as_slice(), &[head]);
    assert!(closure
        .owners()
        .iter()
        .all(|owner| owner.material().is_none()));
}

fn runtime_skill_digest(byte: char) -> String {
    format!("sha256:{}", byte.to_string().repeat(64))
}

fn runtime_skill_owner_with_learning(
    owning_scope: RuntimeSkillOwningScope,
    learning_id: &str,
    digest_byte: char,
) -> RuntimeSkillOwnerRecord {
    let learning_digest = runtime_skill_digest(digest_byte);
    RuntimeSkillOwnerRecord::build(
        "space-1",
        owning_scope,
        RuntimeSkillCreationRef::TaskLearningPromotion {
            learning_id: learning_id.into(),
            learning_digest: learning_digest.clone(),
        },
        1,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability: RuntimeSkillApplicability::Global,
            triggers: Vec::new(),
            constraints: Vec::new(),
            premises: Vec::new(),
            failure_modes: vec![RuntimeSkillFailureMode::RequiredPremiseUnsatisfied],
            evidence_bindings: vec![RuntimeSkillEvidenceBinding {
                kind: RuntimeSkillEvidenceKind::TaskLearning,
                safe_ref: learning_id.into(),
                source_digest: learning_digest,
            }],
            projection_policy: RuntimeSkillProjectionPolicy {
                privacy_class: MemoryPrivacyClass::SharedWithSubject,
                model_projection_allowed: true,
                require_all_mandatory_premises: true,
            },
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
        },
        RuntimeSkillProceduralContent {
            title: "Deploy safely".into(),
            topic: "deployment".into(),
            summary: "Use a governed release sequence.".into(),
            procedure: "Verify evidence, deploy, then inspect the receipt.".into(),
        },
        RuntimeSkillLifecycle::created(100).expect("created lifecycle"),
        MemoryPrivacyClass::SharedWithSubject,
    )
    .expect("runtime skill owner")
}

fn runtime_skill_owner(owning_scope: RuntimeSkillOwningScope) -> RuntimeSkillOwnerRecord {
    runtime_skill_owner_with_learning(owning_scope, "learning-1", 'b')
}

fn governed_environment_document(document_id: &str) -> GovernedEvidenceDocument {
    let source_locator = format!("opaque://environment/{document_id}");
    let canonical_evidence_group =
        bm_core::memory::canonical_recall_evidence_group("environment:runtime-skill");
    let body = "governed environment premise".to_string();
    let content_digest = governed_evidence_document_content_digest(
        &source_locator,
        &canonical_evidence_group,
        None,
        &body,
        &[],
    );
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: "space-1".into(),
        mounted_subject_id: "subject-1".into(),
        document_id: document_id.into(),
        scope: Default::default(),
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator,
        canonical_evidence_group,
        evidence_family_group: None,
        source_revision: 1,
        body,
        chunks: Vec::new(),
        content_digest,
        authority: MemoryEvidenceAuthority::RuntimeObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: 90,
    };
    let GovernedEvidenceDocumentPlan::Created(document) =
        plan_governed_evidence_document_upsert(None, &draft, 100, 1)
    else {
        panic!("governed environment document");
    };
    document
}

fn runtime_skill_owner_with_governed_evidence(
    owning_scope: RuntimeSkillOwningScope,
    evidence_refs: Vec<GovernedOwnerRevisionRef>,
) -> RuntimeSkillOwnerRecord {
    let mut owner = runtime_skill_owner_with_learning(owning_scope.clone(), "learning-1", 'b');
    let evidence_ref = evidence_refs
        .first()
        .cloned()
        .expect("at least one governed evidence ref");
    owner = RuntimeSkillOwnerRecord::build(
        "space-1",
        owning_scope,
        owner.creation_ref,
        1,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability: RuntimeSkillApplicability::Global,
            triggers: Vec::new(),
            constraints: Vec::new(),
            premises: vec![RuntimeSkillPremiseRequirement {
                premise: RuntimeSkillPremise::GovernedEnvironmentEvidence {
                    evidence_revision_ref: evidence_ref,
                },
                required: true,
                valid_from: 1,
                valid_until: None,
                privacy_class: MemoryPrivacyClass::SharedWithSubject,
                governed_evidence_refs: evidence_refs,
            }],
            failure_modes: vec![RuntimeSkillFailureMode::RequiredPremiseUnsatisfied],
            evidence_bindings: owner.intrinsic_contract.evidence_bindings,
            projection_policy: owner.intrinsic_contract.projection_policy,
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::EnvironmentPremise],
        },
        owner.procedural_content,
        owner.lifecycle,
        owner.privacy_class,
    )
    .expect("runtime skill owner with governed evidence");
    owner
}

fn runtime_skill_expected_reads(
    scopes: &[RuntimeSkillOwningScope],
    owner_keys: &[String],
) -> BTreeSet<(String, String)> {
    use crate::store_internal::schema::{
        PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    };
    use bm_core::memory::{ProceduralSubjectInitializationV1, ProceduralSubjectScopeV1};
    let mut addresses = BTreeSet::new();
    for scope in scopes {
        addresses.insert((
            crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.into(),
            runtime_skill_scope_manifest_key("space-1", scope).unwrap(),
        ));
        if let RuntimeSkillOwningScope::Subject { mounted_subject_id } = scope {
            let subject = ProceduralSubjectScopeV1 {
                memory_space_id: "space-1".into(),
                mounted_subject_id: mounted_subject_id.clone(),
            };
            addresses.insert((
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                subject.root_key().unwrap(),
            ));
            addresses.insert((
                PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE.into(),
                ProceduralSubjectInitializationV1::key(&subject).unwrap(),
            ));
        }
    }
    addresses.extend(owner_keys.iter().map(|key| {
        (
            crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.into(),
            key.clone(),
        )
    }));
    addresses
}

fn runtime_skill_scope_documents(
    owning_scope: RuntimeSkillOwningScope,
) -> (
    BTreeMap<(String, String), serde_json::Value>,
    RuntimeSkillOwnerRecord,
) {
    let owner = runtime_skill_owner(owning_scope.clone());
    let manifest = RuntimeSkillScopeManifest::build(
        1,
        "space-1",
        owning_scope,
        [RuntimeSkillOwnerBinding::from_record(&owner).expect("owner binding")],
        4,
    )
    .expect("scope manifest");
    let documents = BTreeMap::from([
        (
            (
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(manifest).expect("manifest JSON"),
        ),
        (
            (
                crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                owner.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&owner).expect("owner JSON"),
        ),
    ]);
    (documents, owner)
}

fn runtime_skill_scope_documents_with_two_owners(
    owning_scope: RuntimeSkillOwningScope,
) -> (
    BTreeMap<(String, String), serde_json::Value>,
    Vec<RuntimeSkillOwnerRecord>,
) {
    let owners = vec![
        runtime_skill_owner_with_learning(owning_scope.clone(), "learning-1", 'b'),
        runtime_skill_owner_with_learning(owning_scope.clone(), "learning-2", 'c'),
    ];
    let manifest = RuntimeSkillScopeManifest::build(
        1,
        "space-1",
        owning_scope,
        owners
            .iter()
            .map(RuntimeSkillOwnerBinding::from_record)
            .collect::<Result<Vec<_>>>()
            .expect("owner bindings"),
        2,
    )
    .expect("two-owner scope manifest");
    let mut documents = BTreeMap::from([(
        (
            crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            manifest.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(manifest).expect("manifest JSON"),
    )]);
    documents.extend(owners.iter().map(|owner| {
        (
            (
                crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                owner.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(owner).expect("owner JSON"),
        )
    }));
    (documents, owners)
}

fn long_term_owner_ref() -> GovernedMemoryOwnerRef {
    GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "state-1")
}

fn long_term_material(
    owner_revision: u64,
    valid_from: u64,
    predecessor: Option<GovernedOwnerRevisionRef>,
) -> LongTermMemoryVersionMaterial {
    let mut material = LongTermMemoryVersionMaterial {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: "space-1".into(),
        factual_owner_id: "space-1".into(),
        owner_ref: long_term_owner_ref(),
        owner_revision,
        governed_content: LongTermMemoryGovernedContent {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,
            kind: LongTermMemoryKind::Fact,
            topic: "deployment".into(),
            content: format!("active generation {owner_revision}"),
            keywords: vec!["generation".into()],
            source_chat_id: None,
            source_type: LongTermMemorySourceType::SystemRuntime,
            source_scope: LongTermMemorySourceScope::World,
            provenance: LongTermMemoryProvenance::new(
                MemoryEvidenceAuthority::ProgramMemoryCanonical,
            ),
            confidence: LongTermMemoryConfidence::High,
            freshness: LongTermMemoryFreshness::Dynamic,
            stale_hint: LongTermMemoryStaleHint::VerifyAgainstCurrentState,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 0,
            created_at: 10,
            updated_at: valid_from,
            observed_at: valid_from,
            correction_evidence: None,
            confirmation_evidence: None,
            source_revision: Some(owner_revision),
            last_used_at: 0,
        },
        governed_evidence_refs: Vec::new(),
        origin: LongTermMemoryVersionOrigin {
            valid_from,
            observed_at: valid_from,
            predecessor,
        },
        privacy_class: MemoryPrivacyClass::PublicRuntime,
        subject_visibility: bm_core::memory::MemorySubjectVisibilityPolicy::AllSubjects,
        content_digest: String::new(),
    };
    material.content_digest = material
        .canonical_content_digest()
        .expect("material digest");
    material
}

fn long_term_owner_documents() -> (BTreeMap<(String, String), serde_json::Value>, String) {
    let first = long_term_material(1, 10, None);
    let second = long_term_material(2, 20, Some(first.owner_revision_ref()));
    let transition = bm_core::memory::GovernedOwnerTransition {
        predecessor: first.owner_revision_ref(),
        terminated_at: 20,
        termination: GovernedOwnerTermination::Corrected,
        successor: Some(second.owner_revision_ref()),
    };
    let mut revision = LongTermMemoryControlRevision {
        basis: bm_core::memory::LongTermTransitionBasis::ExplicitControl,
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "correct-state-1-r1".into(),
        memory_space_id: "space-1".into(),
        factual_owner_id: "space-1".into(),
        operation: LongTermControlOperation::Correct,
        invalidation_reason_code: None,
        transition: transition.clone(),
        predecessor_material_digest: first.content_digest.clone(),
        successor_material_digest: Some(second.content_digest.clone()),
        governed_evidence_refs: Vec::new(),
        reason: "replace stale state".into(),
        actor_subject_id: None,
        created_at: 20,
        content_digest: String::new(),
    };
    revision.content_digest = revision.canonical_content_digest().expect("control digest");
    revision.validate_contract().expect("control contract");
    let control_key = scoped_long_term_control_storage_key(
        "space-1",
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision.revision_id,
    )
    .expect("control key");
    let transition_binding = LongTermMemoryVersionTransitionBinding::new(
        transition.predecessor.clone(),
        control_key.clone(),
        revision.content_digest.clone(),
    )
    .expect("transition binding");
    let materials = vec![first.clone(), second.clone()];
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: "space-1".into(),
        factual_owner_id: "space-1".into(),
        owner_ref: long_term_owner_ref(),
        current_revision: 2,
        retained_revision_digests: materials
            .iter()
            .map(|material| LongTermMemoryRetainedRevisionDigest {
                owner_revision: material.owner_revision,
                content_digest: material.content_digest.clone(),
            })
            .collect(),
        terminal_transition_ref: None,
        manifest_revision: 2,
    };
    let root = LongTermMemoryVersionScopeManifest::build(
        "space-1",
        "space-1",
        2,
        std::slice::from_ref(&head),
        &materials,
        std::slice::from_ref(&transition),
        std::slice::from_ref(&transition_binding),
        4,
    )
    .expect("long-term scope manifest");
    let documents = BTreeMap::from([
        (
            (
                crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
                root.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(root).expect("root JSON"),
        ),
        (
            (
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                long_term_version_head_key("space-1", "space-1", &head.owner_ref)
                    .expect("head key"),
            ),
            bm_core::compact_runtime::json::to_value(head).expect("head JSON"),
        ),
        (
            (
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                long_term_version_material_key(
                    "space-1",
                    "space-1",
                    &first.owner_ref,
                    first.owner_revision,
                )
                .expect("first key"),
            ),
            bm_core::compact_runtime::json::to_value(first).expect("first JSON"),
        ),
        (
            (
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                long_term_version_material_key(
                    "space-1",
                    "space-1",
                    &second.owner_ref,
                    second.owner_revision,
                )
                .expect("second key"),
            ),
            bm_core::compact_runtime::json::to_value(second).expect("second JSON"),
        ),
        (
            (
                LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                control_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(revision).expect("control JSON"),
        ),
    ]);
    (documents, control_key)
}

fn two_owner_long_term_documents() -> BTreeMap<(String, String), serde_json::Value> {
    let (mut documents, _) = long_term_owner_documents();
    let root_key = long_term_version_scope_manifest_key("space-1", "space-1").expect("root key");
    let original_root = documents
        .get(&(
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            root_key.clone(),
        ))
        .cloned()
        .and_then(|value| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionScopeManifest>(value)
                .ok()
        })
        .expect("original root");
    let first_head_key = long_term_version_head_key("space-1", "space-1", &long_term_owner_ref())
        .expect("first head key");
    let first_head = documents
        .get(&(
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
            first_head_key,
        ))
        .cloned()
        .and_then(|value| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(value).ok()
        })
        .expect("first head");
    let mut materials = first_head
        .retained_revision_digests
        .iter()
        .map(|retained| {
            let key = long_term_version_material_key(
                "space-1",
                "space-1",
                &first_head.owner_ref,
                retained.owner_revision,
            )
            .expect("first owner material key");
            documents
                .get(&(
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                    key,
                ))
                .cloned()
                .and_then(|value| {
                    bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionMaterial>(
                        value,
                    )
                    .ok()
                })
                .expect("first owner material")
        })
        .collect::<Vec<_>>();
    let transition = original_root
        .transition_bindings
        .first()
        .and_then(|binding| {
            documents
                .get(&(
                    LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                    binding.control_revision_physical_key.clone(),
                ))
                .cloned()
        })
        .and_then(|value| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryControlRevision>(value).ok()
        })
        .expect("first owner control revision")
        .transition;

    let second_owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "state-2");
    let mut second_material = long_term_material(1, 15, None);
    second_material.owner_ref = second_owner.clone();
    second_material.governed_content.topic = "secondary deployment".into();
    second_material.governed_content.content = "independent generation".into();
    second_material.content_digest = second_material
        .canonical_content_digest()
        .expect("second material digest");
    let second_head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: "space-1".into(),
        factual_owner_id: "space-1".into(),
        owner_ref: second_owner,
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: second_material.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    materials.push(second_material.clone());
    let heads = vec![first_head, second_head.clone()];
    let root = LongTermMemoryVersionScopeManifest::build(
        "space-1",
        "space-1",
        3,
        &heads,
        &materials,
        std::slice::from_ref(&transition),
        &original_root.transition_bindings,
        4,
    )
    .expect("two-owner root");
    documents.insert(
        (
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            root_key,
        ),
        bm_core::compact_runtime::json::to_value(root).expect("two-owner root JSON"),
    );
    documents.insert(
        (
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
            long_term_version_head_key("space-1", "space-1", &second_head.owner_ref)
                .expect("second head key"),
        ),
        bm_core::compact_runtime::json::to_value(second_head).expect("second head JSON"),
    );
    documents.insert(
        (
            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
            long_term_version_material_key(
                "space-1",
                "space-1",
                &second_material.owner_ref,
                second_material.owner_revision,
            )
            .expect("second material key"),
        ),
        bm_core::compact_runtime::json::to_value(second_material).expect("second material JSON"),
    );
    documents
}

impl StoreImmutableReadSession for CountingSession {
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        *self.json_calls.lock().unwrap() += 1;
        Ok(addresses
            .iter()
            .map(|(namespace, key)| StoreBoundedKnownJsonRead {
                namespace: namespace.clone(),
                key: key.clone(),
                value: (key == "present").then(|| serde_json::json!({"ok": true})),
            })
            .collect())
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        *self.blob_calls.lock().unwrap() += 1;
        Ok(addresses
            .iter()
            .map(|(namespace, key)| StoreBoundedKnownBlobRead {
                namespace: namespace.clone(),
                key: key.clone(),
                value: (key == "present").then(|| b"ok".to_vec()),
            })
            .collect())
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        Ok(StoreReadReceipt {
            state_digest: "0".repeat(64),
            json_doc_count: 1,
            blob_count: 1,
            event_count: 0,
            entry_count: 4,
            json_bytes: 11,
            blob_bytes: 2,
        })
    }
}

#[test]
fn cached_context_reads_each_present_and_absent_address_once() {
    let json_calls = Arc::new(Mutex::new(0));
    let blob_calls = Arc::new(Mutex::new(0));
    let session = CountingSession {
        json_calls: json_calls.clone(),
        blob_calls: blob_calls.clone(),
    };
    let mut context = RecallImmutableReadContext::new(Box::new(session));

    assert!(context.read_json_value("ns", "present").unwrap().is_some());
    assert!(context.read_json_value("ns", "present").unwrap().is_some());
    assert!(context.read_json_value("ns", "absent").unwrap().is_none());
    assert!(context.read_json_value("ns", "absent").unwrap().is_none());
    assert!(context.read_blob("blob", "present").unwrap().is_some());
    assert!(context.read_blob("blob", "present").unwrap().is_some());
    assert!(context.read_blob("blob", "absent").unwrap().is_none());
    assert!(context.read_blob("blob", "absent").unwrap().is_none());

    assert_eq!(*json_calls.lock().unwrap(), 2);
    assert_eq!(*blob_calls.lock().unwrap(), 2);
    assert_eq!(context.cached_address_counts(), (2, 2));
    let (receipt, evidence) = context.finish().expect("exact context finish");
    assert_eq!(receipt.entry_count, 4);
    assert!(evidence.read_set_exact);
}

#[test]
fn materialized_view_takes_the_cached_read_set_once_without_copying_it() {
    let mut context = RecallImmutableReadContext::new(Box::new(CountingSession {
        json_calls: Arc::new(Mutex::new(0)),
        blob_calls: Arc::new(Mutex::new(0)),
    }));
    context.read_json_value("ns", "present").unwrap();
    context.read_json_value("ns", "absent").unwrap();
    context.read_blob("blob", "present").unwrap();
    context.read_blob("blob", "absent").unwrap();

    let view = context.take_materialized_view();

    assert_eq!(context.cached_address_counts(), (0, 0));
    assert!(view.json_value("ns", "present").is_some());
    assert_eq!(view.blob("blob", "present"), Some(b"ok".as_slice()));
    let (receipt, evidence) = context.finish().expect("exact context finish after view");
    assert_eq!(receipt.entry_count, 4);
    assert!(evidence.read_set_exact);
}

#[test]
fn runtime_skill_subject_and_shared_program_closures_remain_scope_separated_in_the_view() {
    let subject_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "subject-1".into(),
    };
    let shared_scope = RuntimeSkillOwningScope::SharedProgram;
    let (mut documents, subject_owner) = runtime_skill_scope_documents(subject_scope.clone());
    let (shared_documents, shared_owner) = runtime_skill_scope_documents(shared_scope.clone());
    documents.extend(shared_documents);
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: documents.clone(),
    }));

    context
        .materialize_runtime_skill_scopes("space-1", "subject-1", 1)
        .expect("both exact runtime skill scopes");
    let view = context.take_materialized_view();

    let subject = view
        .runtime_skill_scope("space-1", &subject_scope)
        .expect("materialized subject scope");
    assert_eq!(
        subject.manifest().expect("subject manifest").owning_scope,
        subject_scope
    );
    assert_eq!(subject.records(), [subject_owner]);

    let shared = view
        .runtime_skill_scope("space-1", &shared_scope)
        .expect("materialized shared-program scope");
    assert_eq!(
        shared.manifest().expect("shared manifest").owning_scope,
        shared_scope
    );
    assert_eq!(shared.records(), [shared_owner]);
}

#[test]
fn runtime_skill_absent_manifest_is_an_explicit_empty_scope() {
    let subject_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "subject-1".into(),
    };
    let shared_scope = RuntimeSkillOwningScope::SharedProgram;
    let (documents, owner) = runtime_skill_scope_documents(subject_scope.clone());
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: documents.clone(),
    }));

    context
        .materialize_runtime_skill_scopes("space-1", "subject-1", 1)
        .expect("missing shared manifest is an empty scope");
    assert_eq!(
        context
            .json_observations
            .keys()
            .cloned()
            .collect_btree_set(),
        runtime_skill_expected_reads(
            &[subject_scope, shared_scope.clone()],
            &[owner.physical_key]
        )
    );
    let view = context.take_materialized_view();
    let shared = view
        .runtime_skill_scope("space-1", &shared_scope)
        .expect("shared scope was materialized");
    assert_eq!(shared.memory_space_id(), "space-1");
    assert_eq!(shared.owning_scope(), &shared_scope);
    assert!(shared.manifest().is_none());
    assert!(shared.records().is_empty());
}

#[test]
fn runtime_skill_governed_premise_evidence_is_an_exact_session_read() {
    let subject_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "subject-1".into(),
    };
    let evidence_ref = GovernedOwnerRevisionRef {
        owner_ref: GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            "environment-1",
        ),
        owner_revision: 1,
    };
    let owner = runtime_skill_owner_with_governed_evidence(
        subject_scope.clone(),
        vec![evidence_ref.clone()],
    );
    let manifest = RuntimeSkillScopeManifest::build(
        1,
        "space-1",
        subject_scope,
        [RuntimeSkillOwnerBinding::from_record(&owner).expect("owner binding")],
        1,
    )
    .expect("scope manifest");
    let documents = BTreeMap::from([
        (
            (
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(manifest).expect("manifest JSON"),
        ),
        (
            (
                crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                owner.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&owner).expect("owner JSON"),
        ),
    ]);
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: documents.clone(),
    }));
    context
        .materialize_runtime_skill_scopes("space-1", "subject-1", 1)
        .expect("runtime skill closure");
    context
        .materialize_runtime_skill_premise_evidence("space-1", "subject-1", 1, 1)
        .expect("exact missing evidence read");
    let mut expected_reads = runtime_skill_expected_reads(
        &[
            owner.owning_scope.clone(),
            RuntimeSkillOwningScope::SharedProgram,
        ],
        std::slice::from_ref(&owner.physical_key),
    );
    let evidence_document = governed_environment_document("environment-1");
    expected_reads.insert((
        crate::store_internal::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        evidence_document.physical_key.clone(),
    ));
    assert_eq!(
        context
            .json_observations
            .keys()
            .cloned()
            .collect_btree_set(),
        expected_reads
    );
    let view = context.take_materialized_view();
    assert_eq!(
        view.runtime_skill_premise_evidence(&evidence_ref),
        Some(false)
    );

    let mut documents_with_evidence = documents;
    documents_with_evidence.insert(
        (
            crate::store_internal::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
            evidence_document.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(evidence_document).expect("evidence JSON"),
    );
    let mut present_context = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: documents_with_evidence,
    }));
    present_context
        .materialize_runtime_skill_scopes("space-1", "subject-1", 1)
        .expect("runtime skill closure");
    present_context
        .materialize_runtime_skill_premise_evidence("space-1", "subject-1", 1, 1)
        .expect("exact present evidence read");
    let present_view = present_context.take_materialized_view();
    assert_eq!(
        present_view.runtime_skill_premise_evidence(&evidence_ref),
        Some(true)
    );
}

#[test]
fn runtime_skill_premise_evidence_budget_rejects_n_plus_one_before_evidence_io() {
    let subject_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "subject-1".into(),
    };
    let evidence_refs = ["environment-1", "environment-2"]
        .into_iter()
        .map(|owner_id| GovernedOwnerRevisionRef {
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                owner_id,
            ),
            owner_revision: 1,
        })
        .collect::<Vec<_>>();
    let owner = runtime_skill_owner_with_governed_evidence(subject_scope.clone(), evidence_refs);
    let manifest = RuntimeSkillScopeManifest::build(
        1,
        "space-1",
        subject_scope,
        [RuntimeSkillOwnerBinding::from_record(&owner).expect("owner binding")],
        1,
    )
    .expect("scope manifest");
    let documents = BTreeMap::from([
        (
            (
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(manifest).expect("manifest JSON"),
        ),
        (
            (
                crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                owner.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(owner).expect("owner JSON"),
        ),
    ]);
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession { json: documents }));
    context
        .materialize_runtime_skill_scopes("space-1", "subject-1", 1)
        .expect("runtime skill closure");
    let before_reads = context.json_observations.clone();
    let error = context
        .materialize_runtime_skill_premise_evidence("space-1", "subject-1", 1, 1)
        .expect_err("two evidence refs cannot fit one read slot");
    assert_eq!(error.stage(), "recall_runtime_skill_premise_evidence");
    assert_eq!(
        context.json_observations, before_reads,
        "budget rejection must perform no additional evidence IO"
    );
    assert!(!context
        .json_observations
        .keys()
        .any(|(namespace, _)| namespace
            == crate::store_internal::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE));
}

#[test]
fn runtime_skill_task_evidence_is_bound_to_typed_source_and_session_scope() {
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: BTreeMap::new(),
    }));
    context
        .bind_runtime_skill_task_evidence(
            PremiseTypedSource::TaskRun,
            "run-1",
            "space-1",
            "channel-1",
            "chat-1",
        )
        .expect("session-bound TaskRun evidence");
    context
        .bind_runtime_skill_task_evidence(
            PremiseTypedSource::TaskLearning,
            "learning-1",
            "space-1",
            "channel-1",
            "chat-1",
        )
        .expect("session-bound TaskLearning evidence");
    let view = context.take_materialized_view();

    assert!(view
        .runtime_skill_task_evidence_present(
            PremiseTypedSource::TaskRun,
            "run-1",
            "space-1",
            "channel-1",
            "chat-1",
        )
        .expect("exact TaskRun presence"));
    assert!(view
        .runtime_skill_task_evidence_present(
            PremiseTypedSource::TaskLearning,
            "learning-1",
            "space-1",
            "channel-1",
            "chat-1",
        )
        .expect("exact TaskLearning presence"));
    for (source, safe_ref, memory_space_id, channel_id, chat_id) in [
        (
            PremiseTypedSource::TaskLearning,
            "run-1",
            "space-1",
            "channel-1",
            "chat-1",
        ),
        (
            PremiseTypedSource::TaskRun,
            "run-1",
            "other-space",
            "channel-1",
            "chat-1",
        ),
        (
            PremiseTypedSource::TaskRun,
            "run-1",
            "space-1",
            "other-channel",
            "chat-1",
        ),
        (
            PremiseTypedSource::TaskRun,
            "run-1",
            "space-1",
            "channel-1",
            "other-chat",
        ),
    ] {
        assert!(!view
            .runtime_skill_task_evidence_present(
                source,
                safe_ref,
                memory_space_id,
                channel_id,
                chat_id,
            )
            .expect("mismatched evidence is absent"));
    }
    assert!(view
        .runtime_skill_task_evidence_present(
            PremiseTypedSource::TaskArtifact,
            "artifact-1",
            "space-1",
            "channel-1",
            "chat-1",
        )
        .is_err());
}

#[test]
fn runtime_skill_scope_budget_is_exact_and_rejects_n_plus_one_before_owner_io() {
    let subject_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "subject-1".into(),
    };
    let (documents, owners) = runtime_skill_scope_documents_with_two_owners(subject_scope.clone());
    let mut exact = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: documents.clone(),
    }));
    let records = exact
        .materialize_runtime_skill_scope("space-1", &subject_scope, 2)
        .expect("exact owner budget")
        .expect("subject manifest");
    assert_eq!(records, owners);
    assert_eq!(
        exact.json_observations.keys().cloned().collect_btree_set(),
        runtime_skill_expected_reads(
            std::slice::from_ref(&subject_scope),
            &owners
                .iter()
                .map(|owner| owner.physical_key.clone())
                .collect::<Vec<_>>()
        )
    );
    let error = exact
        .materialize_runtime_skill_scope("space-1", &subject_scope, 1)
        .expect_err("a cached scope cannot bypass a tighter request bound");
    assert_eq!(error.stage(), "recall_runtime_skill_scope");

    let mut n_plus_one =
        RecallImmutableReadContext::new(Box::new(JsonMapSession { json: documents }));
    let error = n_plus_one
        .materialize_runtime_skill_scope("space-1", &subject_scope, 1)
        .expect_err("two bound owners cannot fit one slot");
    assert_eq!(error.stage(), "recall_runtime_skill_scope");
    assert_eq!(
        n_plus_one
            .json_observations
            .keys()
            .cloned()
            .collect_btree_set(),
        runtime_skill_expected_reads(std::slice::from_ref(&subject_scope), &[]),
        "only the subject authority and exact manifest may be read before owner budget rejection"
    );

    let (zero_documents, _) = runtime_skill_scope_documents(subject_scope.clone());
    let mut zero = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: zero_documents,
    }));
    let error = zero
        .materialize_runtime_skill_scope("space-1", &subject_scope, 0)
        .expect_err("zero owner budget");
    assert_eq!(error.stage(), "recall_runtime_skill_scope");
    assert_eq!(zero.cached_address_counts(), (0, 0));
}

#[test]
fn runtime_skill_manifest_binding_drift_fails_closed() {
    let subject_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "subject-1".into(),
    };
    let manifest_key =
        runtime_skill_scope_manifest_key("space-1", &subject_scope).expect("manifest key");
    let manifest_address = (
        crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
        manifest_key,
    );

    let (mut missing_binding, _) = runtime_skill_scope_documents(subject_scope.clone());
    let mut manifest = missing_binding
        .get(&manifest_address)
        .cloned()
        .and_then(|value| {
            bm_core::compact_runtime::json::from_value::<RuntimeSkillScopeManifest>(value).ok()
        })
        .expect("manifest");
    manifest.owner_bindings.clear();
    manifest.owner_count = 0;
    missing_binding.insert(
        manifest_address.clone(),
        bm_core::compact_runtime::json::to_value(manifest).expect("manifest JSON"),
    );
    RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: missing_binding,
    }))
    .materialize_runtime_skill_scope("space-1", &subject_scope, 2)
    .expect_err("a missing binding must invalidate the manifest");

    let (mut duplicate_binding, _) = runtime_skill_scope_documents(subject_scope.clone());
    let mut manifest = duplicate_binding
        .get(&manifest_address)
        .cloned()
        .and_then(|value| {
            bm_core::compact_runtime::json::from_value::<RuntimeSkillScopeManifest>(value).ok()
        })
        .expect("manifest");
    manifest
        .owner_bindings
        .push(manifest.owner_bindings[0].clone());
    manifest.owner_count = 2;
    duplicate_binding.insert(
        manifest_address.clone(),
        bm_core::compact_runtime::json::to_value(manifest).expect("manifest JSON"),
    );
    RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: duplicate_binding,
    }))
    .materialize_runtime_skill_scope("space-1", &subject_scope, 2)
    .expect_err("a duplicate binding must invalidate the manifest");

    let (mut extra_binding, owners) =
        runtime_skill_scope_documents_with_two_owners(subject_scope.clone());
    extra_binding.remove(&(
        crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
        owners[1].physical_key.clone(),
    ));
    RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: extra_binding,
    }))
    .materialize_runtime_skill_scope("space-1", &subject_scope, 2)
    .expect_err("an extra binding without its owner must fail closed");

    let (mut cross_scope, subject_owner) = runtime_skill_scope_documents(subject_scope.clone());
    let shared_owner = runtime_skill_owner(RuntimeSkillOwningScope::SharedProgram);
    cross_scope.insert(
        (
            crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
            subject_owner.physical_key,
        ),
        bm_core::compact_runtime::json::to_value(shared_owner).expect("shared owner JSON"),
    );
    RecallImmutableReadContext::new(Box::new(JsonMapSession { json: cross_scope }))
        .materialize_runtime_skill_scope("space-1", &subject_scope, 2)
        .expect_err("a cross-scope owner must fail closed");
}

#[test]
fn runtime_skill_scope_materialization_is_manifest_first_exact_and_scope_bound() {
    let subject_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "subject-1".into(),
    };
    let (documents, owner) = runtime_skill_scope_documents(subject_scope.clone());
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession { json: documents }));
    let records = context
        .materialize_runtime_skill_scope("space-1", &subject_scope, 4)
        .expect("exact subject closure")
        .expect("subject manifest");
    assert_eq!(records, vec![owner.clone()]);
    assert_eq!(
        context
            .json_observations
            .keys()
            .cloned()
            .collect_btree_set(),
        runtime_skill_expected_reads(
            std::slice::from_ref(&subject_scope),
            std::slice::from_ref(&owner.physical_key)
        )
    );

    let (mut missing_documents, _) = runtime_skill_scope_documents(subject_scope.clone());
    missing_documents.remove(&(
        crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
        owner.physical_key.clone(),
    ));
    let error = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: missing_documents,
    }))
    .materialize_runtime_skill_scope("space-1", &subject_scope, 4)
    .expect_err("a bound owner cannot be absent");
    assert_eq!(error.stage(), "recall_runtime_skill_scope");

    let (mut drifted_documents, _) = runtime_skill_scope_documents(subject_scope.clone());
    drifted_documents
        .get_mut(&(
            crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
            owner.physical_key.clone(),
        ))
        .and_then(serde_json::Value::as_object_mut)
        .expect("owner object")
        .insert(
            "content_digest".into(),
            serde_json::json!(runtime_skill_digest('f')),
        );
    let error = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: drifted_documents,
    }))
    .materialize_runtime_skill_scope("space-1", &subject_scope, 4)
    .expect_err("manifest digest drift must fail closed");
    assert_eq!(error.stage(), "runtime_skill_owner_binding");

    let shared_scope = RuntimeSkillOwningScope::SharedProgram;
    let (shared_documents, _) = runtime_skill_scope_documents(shared_scope);
    let error = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: shared_documents,
    }))
    .materialize_runtime_skill_scope("space-1", &subject_scope, 4)
    .expect("subject root is absent rather than scanned");
    assert!(error.is_none());
}

#[test]
fn long_term_owner_closure_reads_retained_materials_and_control_in_one_session() {
    let (documents, control_key) = long_term_owner_documents();
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession { json: documents }));
    let before = context
        .select_long_term_owner_as_of("space-1", "space-1", &long_term_owner_ref(), 19, 4, 1)
        .expect("as-of predecessor")
        .expect("predecessor projection");
    assert_eq!(before.material.owner_revision, 1);
    assert_eq!(before.validity.valid_until, Some(20));
    let after = context
        .select_long_term_owner_as_of("space-1", "space-1", &long_term_owner_ref(), 20, 4, 1)
        .expect("cached as-of successor")
        .expect("successor projection");
    assert_eq!(after.material.owner_revision, 2);
    assert_eq!(context.cached_address_counts(), (5, 0));

    let (mut missing_control, _) = long_term_owner_documents();
    missing_control.remove(&(
        LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
        control_key,
    ));
    let error = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: missing_control,
    }))
    .materialize_long_term_owner_closure("space-1", "space-1", &long_term_owner_ref(), 4, 1)
    .expect_err("a bound control transition cannot be absent");
    assert_eq!(error.stage(), "recall_long_term_owner_closure");
}

#[test]
fn long_term_owner_join_budget_rejects_a_new_owner_before_materialization() {
    let (documents, _) = long_term_owner_documents();
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession { json: documents }));
    context
        .materialize_long_term_owner_closure("space-1", "space-1", &long_term_owner_ref(), 4, 1)
        .expect("first owner closure");
    let error = context
        .materialize_long_term_owner_closure("space-1", "space-1", &long_term_owner_ref(), 4, 0)
        .expect_err("a cached owner cannot bypass a zero request ceiling");
    assert_eq!(error.stage(), "store_budget_exceeded");
    let second =
        GovernedMemoryOwnerRef::new(bm_core::memory::GovernedMemoryOwnerPlane::LongTerm, "ltm-2");
    let error = context
        .materialize_long_term_owner_closure("space-1", "space-1", &second, 4, 1)
        .expect_err("second distinct owner must be rejected before IO");
    assert_eq!(error.stage(), "store_budget_exceeded");
}

#[test]
fn historical_scope_materialization_is_exact_bounded_and_builds_canonical_authorities() {
    let (documents, _) = long_term_owner_documents();
    let mut context = RecallImmutableReadContext::new(Box::new(JsonMapSession { json: documents }));
    assert!(context
        .materialize_long_term_historical_scope("space-1", "space-1", 4, 1, 1)
        .expect("bounded historical scope"));
    assert_eq!(context.cached_address_counts(), (5, 0));

    let view = context.take_materialized_view();
    let authorities = view
        .historical_long_term_authorities(19, 4, 4, 1)
        .expect("historical authorities");
    let authority = authorities
        .get(&long_term_owner_ref())
        .expect("historical owner");
    assert_eq!(authority.projection().material.owner_revision, 1);
    assert_eq!(authority.projection().validity.valid_until, Some(20));
    assert!(authority.lineage_report().complete);
}

#[test]
fn historical_scope_budget_rejects_zero_and_n_plus_one_before_owner_io() {
    let (documents, _) = long_term_owner_documents();
    let mut zero_context =
        RecallImmutableReadContext::new(Box::new(JsonMapSession { json: documents }));
    let error = zero_context
        .materialize_long_term_historical_scope("space-1", "space-1", 4, 1, 0)
        .expect_err("zero as-of candidate budget");
    assert_eq!(error.stage(), "governed_historical_recall");
    assert_eq!(zero_context.cached_address_counts(), (0, 0));

    let mut n_plus_one_context = RecallImmutableReadContext::new(Box::new(JsonMapSession {
        json: two_owner_long_term_documents(),
    }));
    let error = n_plus_one_context
        .materialize_long_term_historical_scope("space-1", "space-1", 4, 2, 1)
        .expect_err("two bound owners cannot fit one as-of candidate slot");
    assert_eq!(error.stage(), "governed_historical_recall");
    assert_eq!(
        n_plus_one_context.cached_address_counts(),
        (1, 0),
        "only the exact scope root may be read before owner budget rejection"
    );
}
