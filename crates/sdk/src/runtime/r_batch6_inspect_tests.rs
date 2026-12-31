//! R-Batch 6 (`NV-17`) regression tests verifying `MemoryRuntime::inspect()` reads real
//! verified Subject Soul state (unseeded, active founding, corrupted repair-required, and
//! revoked-authority fail-closed).

use super::*;
use crate::storage::types::{Mutation, WriteBatch};
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    SubjectLifecycleState, SubjectSoulFoundingCharterSeedV1, SubjectSoulProvisionIntentV1,
};
use serde_json::json;

fn test_profile() -> ProfileId {
    match std::env::consts::OS {
        "macos" => ProfileId::DesktopMacosEmbeddedSdk,
        "windows" => ProfileId::DesktopWindowsEmbeddedSdk,
        "linux" => ProfileId::DesktopLinuxEmbeddedSdk,
        os => panic!("unsupported test host {os}"),
    }
}

fn inspect_req() -> MemoryInspectionRequest {
    MemoryInspectionRequest {
        query: String::new(),
        system_max_len: 4096,
        pressure: crate::PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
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

#[test]
fn nv17_inspect_reflects_unseeded_active_corrupted_and_revoked_soul() {
    let owner = "r-batch6-owner";
    let agent = "r-batch6-agent";
    let store = MemoryStoreHandle::open_in_memory(
        crate::StoreBackendConfig::in_memory(test_profile()).expect("in-memory config"),
    )
    .expect("in-memory store handle");
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent, owner).expect("identity"))
        .scope(MemoryScope::new("local", "chat-nv17").expect("scope"))
        .store(store.clone())
        .build()
        .expect("build runtime");

    // (a) Unseeded Soul: inspect() succeeds with revision 0, ungrounded shell, no repair needed.
    let unseeded = runtime
        .inspect(inspect_req())
        .expect("inspect unseeded soul");
    let unseeded_surface = &unseeded.operator_action_report.surface;
    assert_eq!(unseeded_surface.soul_governance_view.board_revision, 0);
    assert_eq!(
        unseeded_surface
            .soul_governance_view
            .self_authored_core_updated_at,
        0
    );
    assert!(!unseeded_surface.inspect.subject_shell_grounded);
    assert!(!unseeded_surface.repair.repair_needed);
    assert!(
        !unseeded_surface
            .soul_governance_view
            .runtime_governance_repair_needed
    );

    // (b) Active Founding Soul: inspect() surfaces real verified revision, timestamp, and shell.
    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "nv17-founding-1".into(),
            human_actor_subject_id: crate::primary_human_subject_id(owner),
            charter: Box::new(founding_seed().canonicalize().expect("canonical seed")),
            source_asserted_at: Some(1_700_000_000),
        })
        .expect("provision founding soul");

    let active = runtime
        .inspect(inspect_req())
        .expect("inspect active founding soul");
    let active_surface = &active.operator_action_report.surface;
    assert!(
        active_surface.soul_governance_view.board_revision >= 1,
        "expected board_revision >= 1 after founding, got {}",
        active_surface.soul_governance_view.board_revision
    );
    assert!(
        active_surface
            .soul_governance_view
            .self_authored_core_updated_at
            > 0,
        "expected self_authored_core_updated_at > 0 after founding"
    );
    assert!(
        active_surface.inspect.subject_shell_grounded,
        "expected subject_shell_grounded == true after founding"
    );
    assert!(!active_surface.repair.repair_needed);
    assert!(
        !active_surface
            .soul_governance_view
            .runtime_governance_repair_needed
    );

    // (c) Corrupted Soul KV (`RepairRequired`): tamper `subject_soul_heads` directly so
    //     verified Soul read fails integrity verification; inspect() must surface repair_needed.
    let soul_owner = runtime
        .subject_soul_owner_for_mounted(SubjectSoulSdkOperation::Read)
        .expect("mounted soul owner");
    let head_key = subject_soul_scope_key(
        &soul_owner.memory_space_id,
        &soul_owner.subject_id,
        &soul_owner.soul_id,
    )
    .expect("subject soul head key");
    let mut tamper_batch = WriteBatch::new("nv17-tamper-head");
    tamper_batch.privilege = crate::storage::types::WritePrivilege::SoulGovernance;
    tamper_batch.mutations.push(Mutation::PutJson {
        namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
        key: head_key,
        value: json!({ "corrupted": true }),
    });
    runtime
        .config
        .store_platform
        .storage()
        .commit(tamper_batch)
        .expect("commit tampered head");

    let corrupted = runtime
        .inspect(inspect_req())
        .expect("inspect corrupted soul surfaces repair state");
    let corrupted_surface = &corrupted.operator_action_report.surface;
    assert!(corrupted_surface.repair.repair_needed);
    assert!(
        corrupted_surface
            .soul_governance_view
            .runtime_governance_repair_needed
    );
    assert_eq!(
        corrupted_surface.repair.primary_action,
        "repair_subject_soul"
    );
    assert_eq!(corrupted_surface.soul_governance_view.board_revision, 0);
    assert!(!corrupted_surface.inspect.subject_shell_grounded);
    assert!(
        corrupted_surface
            .repair
            .reasons
            .iter()
            .any(|reason| reason.contains("subject_soul_repair_required")),
        "expected repair.reasons to contain subject_soul_repair_required, got {:?}",
        corrupted_surface.repair.reasons
    );

    // (d) Revoked Authority: suspend the mounted subject in persisted SubjectRegistry;
    //     inspect() must fail closed with Err rather than masking authority denial.
    let space_id = runtime.memory_space_id().to_string();
    let mounted_subject = runtime.subject_id().to_string();
    let root_before = store
        .subject_authority_root(&space_id)
        .expect("read authority root")
        .expect("authority root present");
    let mut updated_registry = root_before.registry.clone();
    let mut mounted_desc = updated_registry
        .subject(&mounted_subject)
        .expect("mounted subject in registry")
        .clone();
    mounted_desc.lifecycle_state = SubjectLifecycleState::Suspended;
    updated_registry
        .upsert_subject(mounted_desc)
        .expect("suspend mounted subject");
    store
        .compare_exchange_subject_registry(&root_before, updated_registry)
        .expect("commit suspended subject authority");

    let revoked_err = match runtime.inspect(inspect_req()) {
        Ok(_) => panic!("revoked authority must fail closed on inspect()"),
        Err(err) => err,
    };
    assert!(
        revoked_err.to_string().contains("authority"),
        "expected authority error on revoked inspect(), got: {revoked_err}"
    );
}

#[test]
fn nv17_inspect_reads_verified_relationship_constitution_and_surfaces_source_holds() {
    use crate::runtime::soul_store::keys::soul_layer_key;
    use crate::storage::types::{Precondition, WritePrivilege};
    use bm_core::memory::{
        plan_subject_soul_generation_layer_delta_v1, CanonicalTurnDelta, ConversationKey,
        ConversationScope, IngressKind, MemoryMutationOperationIdentity,
        MemoryMutationOperationKind, MemoryTurnDeliveryStatus, MemoryTurnProtocol,
        MemoryTurnSource, PostTurnLearningInputV3, ProceduralProjectionBindingV1,
        RelationshipAccessConstraintV1, RelationshipDisclosureCeilingV1,
        RelationshipGovernanceState, RelationshipInheritanceMode, RelationshipPortfolio,
        RelationshipPortfolioEntry, RelationshipScope, RelationshipSourceClausesV1,
        RelationshipSourceControlAuthorityV1, RelationshipSourceControlIntentActionV1,
        RelationshipSourceControlIntentV1, SelfModel, SubjectRelationshipGraph,
        SubjectRelationshipKind, SubjectScopedRuntime, SubjectSoulDeniedRevisionV1,
        SubjectSoulGenerationLayerAuthorityV1, SubjectSoulGenerationLayerBasisV1,
        SubjectSoulGenerationLayerDeltaPlanV1, SubjectSoulGenerationLayerIntentV1,
        SubjectSoulGenerationLayerKindV1, SubjectSoulGenerationLayerMutationV1,
        SubjectSoulManifestAddressV1, SubjectSoulOwnedDocumentV1, SubjectSoulSourceRefV1,
        SubjectSoulSourceWithdrawalIntentV1, SubjectSoulVerifiedSnapshotV1,
        TranscriptAssistantMessage, TranscriptInputMessage,
    };

    let owner = "r-batch6-rel-owner";
    let agent = "r-batch6-rel-agent";
    let relationship_id = "relationship:nv17-rel";
    let store = MemoryStoreHandle::open_in_memory(
        crate::StoreBackendConfig::in_memory(test_profile()).expect("in-memory config"),
    )
    .expect("in-memory store handle");
    let registry = SubjectRegistry::single_agent_default(owner, agent).expect("registry");
    let mounted = crate::default_agent_subject_id(agent);
    let human = crate::primary_human_subject_id(owner);
    let mut graph = SubjectRelationshipGraph::single_agent_default(&registry).expect("graph");
    for edge in &mut graph.edges {
        if (edge.from_subject_id == mounted && edge.to_subject_id == human)
            || (edge.from_subject_id == human && edge.to_subject_id == mounted)
        {
            edge.relationship_id = Some(relationship_id.to_string());
        }
    }
    assert!(graph.edges.iter().any(|edge| {
        edge.relationship_id.as_deref() == Some(relationship_id)
            && edge.kind == SubjectRelationshipKind::CollaboratesWith
    }));

    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent, owner).expect("identity"))
        .scope(MemoryScope::new("local", "chat-nv17").expect("scope"))
        .store(store)
        .subject_registry(registry)
        .subject_relationship_graph(graph)
        .scoped_runtime(SubjectScopedRuntime {
            memory_space_id: crate::default_memory_space_id(owner),
            mounted_subject_id: mounted.clone(),
            actor_subject_id: mounted.clone(),
            agent_id: agent.to_string(),
            relationship_scope: Some(RelationshipScope {
                relationship_id: relationship_id.to_string(),
                channel: "local".to_string(),
                conversation_id: Some("chat-nv17".to_string()),
            }),
            projection_policy: "subject_aware_default".to_string(),
            write_policy: "subject_candidate_then_space_governance".to_string(),
        })
        .build()
        .expect("build relationship runtime");

    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "nv17-rel-founding".into(),
            human_actor_subject_id: human.clone(),
            charter: Box::new(founding_seed().canonicalize().expect("canonical seed")),
            source_asserted_at: Some(1_700_000_000),
        })
        .expect("provision founding soul");

    runtime
        .control_relationship_source(RelationshipSourceControlIntentV1 {
            operation_id: "nv17-rel-create".into(),
            memory_space_id: runtime.memory_space_id().to_string(),
            relationship_id: relationship_id.to_string(),
            mounted_subject_id: mounted.clone(),
            counterparty_subject_ids: vec![human.clone()],
            expected_state: runtime
                .relationship_source_pristine_expected_state(relationship_id)
                .expect("pristine relationship expected state"),
            authority: RelationshipSourceControlAuthorityV1::HumanUser {
                actor_subject_id: human.clone(),
            },
            action: RelationshipSourceControlIntentActionV1::Create {
                clauses: RelationshipSourceClausesV1 {
                    disclosure_ceiling: RelationshipDisclosureCeilingV1::GovernedSummary,
                    access_constraints: vec![
                        RelationshipAccessConstraintV1::NoPrivateRaw,
                        RelationshipAccessConstraintV1::GovernedDisclosureOnly,
                    ],
                    truth_commitments: vec!["state uncertainty".to_string()],
                    mutual_boundary_commitments: vec!["respect explicit refusal".to_string()],
                    repair_commitments: vec!["repair before escalation".to_string()],
                },
                source_asserted_at: Some(1_700_000_000),
                evidence_digest: "c".repeat(64),
            },
        })
        .expect("create relationship source root");

    // Seed RelationshipPortfolio + source-backed SelfModel into the verified Soul generation so
    // `build_policy_view` exercises `relationship_constitution_store` and later source withdrawal
    // legitimately transitions the Soul into `SourceReviewPending`.
    let soul_owner = runtime
        .subject_soul_owner_for_mounted(SubjectSoulSdkOperation::Read)
        .expect("soul owner");
    let soul_store = runtime.config.store_platform.soul_store();
    let budget = runtime.runtime_budget();
    let verified_before = soul_store
        .read_verified_subject_soul(
            &soul_owner.memory_space_id,
            &soul_owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: soul_owner.subject_id.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .expect("read verified soul before layer delta");
    let base_head = verified_before.head.clone().expect("head");
    let base_manifest = verified_before.manifest.clone().expect("manifest");
    let now = runtime
        .config
        .clock
        .now_secs()
        .max(base_head.updated_at + 10);
    let snapshot = SubjectSoulVerifiedSnapshotV1 {
        head: base_head.clone(),
        manifest: base_manifest.clone(),
        current_material: verified_before.current_material.clone(),
        current_core: verified_before.current_core.clone(),
        current_core_document: verified_before.current_core_document.clone(),
        current_revision_ledger: verified_before.current_ledger.clone(),
        current_revision_ledger_document: verified_before.current_ledger_document.clone(),
    };
    let pf_ns = SubjectSoulGenerationLayerKindV1::RelationshipPortfolio.canonical_namespace();
    let pf_key = soul_layer_key(&soul_owner, pf_ns, &mounted).expect("portfolio layer key");
    let portfolio = RelationshipPortfolio {
        entries: vec![RelationshipPortfolioEntry {
            scope_id: relationship_id.to_string(),
            channel: "local".to_string(),
            chat_id: "chat-nv17".to_string(),
            governance_state: RelationshipGovernanceState::Maintain,
            inheritance_mode: RelationshipInheritanceMode::Guarded,
            priority_score: 220,
            reason: "active".to_string(),
            source_updated_at: now,
            last_active_at: now,
            needs_runtime_attention: false,
            last_selected_at: 0,
            next_review_at: 0,
        }],
        updated_at: now,
    };
    let pf_doc = SubjectSoulOwnedDocumentV1::new(
        &soul_owner,
        base_head.generation,
        base_head.current_revision,
        &SubjectSoulManifestAddressV1 {
            namespace: pf_ns.to_string(),
            physical_key: pf_key.clone(),
        },
        &serde_json::to_value(&portfolio).expect("portfolio json"),
    )
    .expect("portfolio doc");
    // Commit a real signed turn so `SelfModel` carries genuine live transcript source lineage.
    let proj_req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Turn {
            turn_id: "nv17-signed-turn".into(),
        },
        temporal_operation: crate::MemoryRecallTemporalOperation::Current,
        user_query: "Please distinguish evidence from guesses.".into(),
        system_max_len: 4096,
        recent_messages_limit: 8,
        pressure: crate::PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };
    let projected = runtime.project(proj_req).expect("project signed turn");
    let receipt = projected
        .report()
        .selection_receipt()
        .expect("formal signed turn receipt")
        .clone();
    let mut learning = PostTurnLearningInputV3::empty();
    learning.selection_receipt = Some(receipt);
    runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "nv17-signed-turn".into(),
                conversation: ConversationScope {
                    channel: "local".into(),
                    chat_id: "chat-nv17".into(),
                    conversation_id: Some("chat-nv17".into()),
                },
                subject: mounted.clone(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "local".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user(
                    "Please distinguish evidence from guesses.",
                )],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant(
                        "I will state what is known and what remains uncertain.",
                    ),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning,
            pressure: crate::PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("finalize signed turn");
    let conv_key = ConversationKey::new(runtime.memory_space_id(), "local", "chat-nv17")
        .expect("conversation key");
    let settled_turn = runtime
        .config
        .platform
        .conversation_transcript_store()
        .get_turn(&conv_key, &mounted, "nv17-signed-turn")
        .expect("load settled turn")
        .expect("settled turn present");
    let src_ref =
        SubjectSoulSourceRefV1::from_transcript(&settled_turn).expect("transcript source ref");

    let sm_ns = SubjectSoulGenerationLayerKindV1::SelfModel.canonical_namespace();
    let sm_key = soul_layer_key(&soul_owner, sm_ns, &mounted).expect("self_model layer key");
    let sm_doc = SubjectSoulOwnedDocumentV1::new(
        &soul_owner,
        base_head.generation,
        base_head.current_revision,
        &SubjectSoulManifestAddressV1 {
            namespace: sm_ns.to_string(),
            physical_key: sm_key.clone(),
        },
        &serde_json::to_value(&SelfModel {
            continuity_anchor: "evidence-backed self model".to_string(),
            updated_at: now,
            ..SelfModel::default()
        })
        .expect("self model json"),
    )
    .expect("self model doc")
    .with_source_lineage(vec![src_ref.clone()])
    .expect("attach source lineage");

    let SubjectSoulGenerationLayerDeltaPlanV1::Commit {
        expected_state,
        intent_digest,
        post_head,
        post_manifest,
        ..
    } = plan_subject_soul_generation_layer_delta_v1(
        &soul_owner,
        &SubjectSoulGenerationLayerBasisV1::Verified {
            snapshot: Box::new(snapshot),
        },
        &SubjectSoulGenerationLayerIntentV1 {
            operation_id: "op-nv17-layers".to_string(),
            authority: SubjectSoulGenerationLayerAuthorityV1::MountedAgentPersona {
                actor_subject_id: mounted.clone(),
            },
            mutations: vec![
                SubjectSoulGenerationLayerMutationV1::Upsert {
                    layer: SubjectSoulGenerationLayerKindV1::RelationshipPortfolio,
                    expected_previous_digest: None,
                    document: Box::new(pf_doc.clone()),
                },
                SubjectSoulGenerationLayerMutationV1::Upsert {
                    layer: SubjectSoulGenerationLayerKindV1::SelfModel,
                    expected_previous_digest: None,
                    document: Box::new(sm_doc.clone()),
                },
            ],
        },
        now,
    )
    .expect("plan layer delta")
    else {
        panic!("expected Commit layer delta");
    };
    let scope_key = subject_soul_scope_key(
        &soul_owner.memory_space_id,
        &soul_owner.subject_id,
        &soul_owner.soul_id,
    )
    .expect("scope key");
    let layer_plan = SubjectSoulStoreMutationPlan::new(
        MemoryMutationOperationIdentity::new(
            "op-nv17-layers",
            &soul_owner.memory_space_id,
            &soul_owner.subject_id,
            &soul_owner.subject_id,
            MemoryMutationOperationKind::SoulProvision,
        )
        .expect("identity"),
        "tx-nv17-layers".to_string(),
        &intent_digest,
        expected_state,
        SubjectSoulStorePostImage {
            head: *post_head.clone(),
            manifest: *post_manifest.clone(),
            current_material: verified_before.current_material.clone(),
            current_core: verified_before.current_core.clone(),
            current_core_document: verified_before.current_core_document.clone(),
            current_ledger: verified_before.current_ledger.clone(),
            current_ledger_document: verified_before.current_ledger_document.clone(),
        },
        WritePrivilege::SoulGovernance,
        vec![
            Precondition::JsonExact {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                expected: serde_json::to_value(&base_head).expect("base head json"),
            },
            Precondition::JsonExact {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                expected: serde_json::to_value(&base_manifest).expect("base manifest json"),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: pf_ns.to_string(),
                key: pf_key,
                value: serde_json::to_value(&pf_doc).expect("pf doc json"),
            },
            Mutation::PutJson {
                namespace: sm_ns.to_string(),
                key: sm_key,
                value: serde_json::to_value(&sm_doc).expect("sm doc json"),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*post_manifest).expect("post manifest json"),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*post_head).expect("post head json"),
            },
            Mutation::AppendEvent(
                MemoryStoreEvent::new(
                    "ev-nv17-layers",
                    MemoryStoreEventKind::MemoryControl,
                    StoreEventScope::system("subject_soul")
                        .with_memory_space(soul_owner.memory_space_id.clone())
                        .with_subject(soul_owner.subject_id.clone()),
                    now,
                )
                .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
                .with_payload("action", "layer_delta"),
            ),
        ],
        Vec::new(),
        Vec::new(),
        now,
    )
    .expect("build layer mutation plan");
    soul_store
        .commit_subject_soul_mutation(layer_plan, &budget)
        .expect("commit portfolio + self_model layers");

    // 1. Active relationship constitution flows through `build_policy_view` via verified Soul.
    let active_rel = runtime
        .inspect(inspect_req())
        .expect("inspect active relationship soul");
    let active_rel_surface = &active_rel.operator_action_report.surface;
    assert_eq!(
        active_rel_surface
            .inspect
            .active_relationship_target
            .as_ref()
            .map(|target| target.scope_id.as_str()),
        Some(relationship_id)
    );
    assert_eq!(
        active_rel_surface
            .policy_view
            .target
            .as_ref()
            .map(|target| target.scope_id.as_str()),
        Some(relationship_id)
    );
    assert!(
        active_rel_surface
            .soul_governance_view
            .relationship_constitution_updated_at
            > 0,
        "expected build_policy_view to compile verified relationship constitution"
    );
    assert_ne!(
        active_rel_surface.repair.primary_action, "repair_subject_soul",
        "healthy verified Soul must not request repair_subject_soul, reasons={:?}",
        active_rel_surface.repair.reasons
    );
    assert!(
        !active_rel_surface
            .repair
            .reasons
            .iter()
            .any(|reason| reason.contains("subject_soul_repair_required")),
        "healthy verified Soul must not carry subject_soul_repair_required: {:?}",
        active_rel_surface.repair.reasons
    );

    // 2. Real source withdrawal puts the Active Soul into `SourceReviewPending`:
    //    `inspect()` must surface `repair_needed = true` and `diff.outstanding` without projecting held body.
    let withdraw_plan = soul_store
        .plan_source_withdrawal_mutation(
            &soul_owner,
            MemoryMutationOperationIdentity::new(
                "op-nv17-withdraw",
                &soul_owner.memory_space_id,
                &soul_owner.subject_id,
                &human,
                MemoryMutationOperationKind::SoulProvision,
            )
            .expect("withdraw identity"),
            "tx-nv17-withdraw".to_string(),
            &SubjectSoulSourceWithdrawalIntentV1 {
                operation_id: "op-nv17-withdraw".to_string(),
                actor_subject_id: human,
                withdrawn_sources: vec![src_ref],
            },
            Vec::new(),
            Vec::new(),
            now + 5,
            &budget,
        )
        .expect("plan source withdrawal")
        .expect("withdrawal must produce a plan");
    soul_store
        .commit_subject_soul_mutation(withdraw_plan, &budget)
        .expect("commit source withdrawal");

    let pending = runtime
        .inspect(inspect_req())
        .expect("inspect under SourceReviewPending");
    let pending_surface = &pending.operator_action_report.surface;
    assert!(pending_surface.repair.repair_needed);
    assert!(
        pending_surface
            .soul_governance_view
            .runtime_governance_repair_needed
    );
    assert_eq!(pending_surface.repair.primary_action, "repair_subject_soul");
    assert_eq!(pending_surface.soul_governance_view.board_revision, 0);
    assert!(!pending_surface.inspect.subject_shell_grounded);
    assert!(
        pending_surface
            .diff
            .outstanding
            .iter()
            .any(|item| item == "subject_soul_repair_required:SourceReviewPending"),
        "expected SourceReviewPending in diff.outstanding, got {:?}",
        pending_surface.diff.outstanding
    );

    // 3. Marking the active revision as denied (`RevisionSourceWithdrawn`) with valid digests
    //    must likewise surface `repair_needed = true` and `RevisionSourceWithdrawn` in `diff.outstanding`.
    let withdrawn_read = soul_store
        .read_verified_subject_soul(
            &soul_owner.memory_space_id,
            &soul_owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: soul_owner.subject_id.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .expect("read verified soul after withdrawal");
    let mut denied_manifest = withdrawn_read.manifest.clone().expect("manifest");
    let mut denied_head = withdrawn_read.head.clone().expect("head");
    let current_material = withdrawn_read
        .current_material
        .as_ref()
        .expect("current material");
    denied_manifest
        .source_review
        .denied_revisions
        .push(SubjectSoulDeniedRevisionV1 {
            generation: denied_head.generation,
            revision: current_material.revision,
            material_digest: current_material.content_digest.clone(),
        });
    denied_manifest
        .refresh_digest()
        .expect("refresh manifest digest");
    denied_head.scope_manifest_digest = denied_manifest.closure_digest.clone();
    denied_head.refresh_digest().expect("refresh head digest");
    let mut deny_batch = WriteBatch::new("nv17-deny-current-revision");
    deny_batch.privilege = WritePrivilege::SoulGovernance;
    deny_batch.mutations.push(Mutation::PutJson {
        namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
        key: scope_key.clone(),
        value: serde_json::to_value(&denied_manifest).expect("denied manifest json"),
    });
    deny_batch.mutations.push(Mutation::PutJson {
        namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
        key: scope_key,
        value: serde_json::to_value(&denied_head).expect("denied head json"),
    });
    runtime
        .config
        .store_platform
        .storage()
        .commit(deny_batch)
        .expect("commit RevisionSourceWithdrawn state");

    let denied = runtime
        .inspect(inspect_req())
        .expect("inspect under RevisionSourceWithdrawn");
    let denied_surface = &denied.operator_action_report.surface;
    assert!(denied_surface.repair.repair_needed);
    assert!(
        denied_surface
            .soul_governance_view
            .runtime_governance_repair_needed
    );
    assert_eq!(denied_surface.repair.primary_action, "repair_subject_soul");
    assert_eq!(denied_surface.soul_governance_view.board_revision, 0);
    assert!(!denied_surface.inspect.subject_shell_grounded);
    assert!(
        denied_surface
            .diff
            .outstanding
            .iter()
            .any(|item| item == "subject_soul_repair_required:RevisionSourceWithdrawn"),
        "expected RevisionSourceWithdrawn in diff.outstanding, got {:?}",
        denied_surface.diff.outstanding
    );
}
