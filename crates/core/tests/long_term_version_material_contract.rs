use bm_core::memory::{
    build_current_dynamic_state_resolution_report,
    build_historical_dynamic_state_resolution_report, build_long_term_current_recall_authority,
    build_long_term_historical_recall_authority, decide_governed_recall_eligibility,
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, project_current_long_term_recall_lifecycle_facts,
    project_historical_long_term_recall_lifecycle_facts, scoped_long_term_control_storage_key,
    select_long_term_historical_recall_query_time, select_long_term_version_as_of,
    select_long_term_version_current, validate_long_term_version_head_closure,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
    GovernedOwnerTermination, GovernedOwnerTransition, GovernedProfileBudgetDrop,
    GovernedRecallAuthorityGates, GovernedRecallDisclosure, GovernedRecallEligibility,
    GovernedRecallEligibilityReason, GovernedRecallTemporalQuery, GovernedRequiredPremiseGate,
    LongTermControlOperation, LongTermMemoryConfidence, LongTermMemoryControlRevision,
    LongTermMemoryFreshness, LongTermMemoryGovernedContent, LongTermMemoryHeadManifest,
    LongTermMemoryKind, LongTermMemoryRetainedRevisionDigest, LongTermMemorySourceScope,
    LongTermMemorySourceType, LongTermMemoryStaleHint, LongTermMemoryTombstone,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionOrigin, LongTermMemoryVersionScopeBuilder,
    LongTermMemoryVersionScopeManifest, LongTermMemoryVersionTransitionBinding,
    LongTermTombstoneScope, LongTermTransitionBasis, MemoryPrivacyClass,
    MemorySubjectVisibilityDecision, MemorySubjectVisibilityPolicy,
    VerifiedPurgedCrossOwnerSuccessor, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_SCHEMA_VERSION, LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
};

const MEMORY_SPACE_ID: &str = "space-1";
const FACTUAL_OWNER_ID: &str = "space-1";
const OWNER_ID: &str = "state-1";

fn owner_ref() -> GovernedMemoryOwnerRef {
    GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, OWNER_ID)
}

fn revision_ref(owner_revision: u64) -> GovernedOwnerRevisionRef {
    GovernedOwnerRevisionRef::try_new(owner_ref(), owner_revision).expect("owner revision ref")
}

fn evidence_ref() -> GovernedOwnerRevisionRef {
    GovernedOwnerRevisionRef::try_new(
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, "evidence-1"),
        1,
    )
    .expect("evidence revision ref")
}

fn material(
    owner_revision: u64,
    valid_from: u64,
    predecessor: Option<GovernedOwnerRevisionRef>,
    content: &str,
) -> LongTermMemoryVersionMaterial {
    let mut material = LongTermMemoryVersionMaterial {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        owner_ref: owner_ref(),
        owner_revision,
        governed_content: LongTermMemoryGovernedContent {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,
            kind: LongTermMemoryKind::Fact,
            topic: "deployment".into(),
            content: content.into(),
            keywords: vec!["region".into()],
            source_chat_id: None,
            source_type: LongTermMemorySourceType::SystemRuntime,
            source_scope: LongTermMemorySourceScope::World,
            provenance: bm_core::memory::LongTermMemoryProvenance {
                source_authority: bm_core::memory::MemoryEvidenceAuthority::RuntimeObservation,
                semantic_judgment_source: Some(
                    bm_core::memory::MemorySemanticJudgmentSource::RuntimeGate,
                ),
            },
            confidence: LongTermMemoryConfidence::High,
            freshness: LongTermMemoryFreshness::Dynamic,
            stale_hint: LongTermMemoryStaleHint::VerifyAgainstCurrentState,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 0,
            created_at: 10,
            updated_at: valid_from,
            observed_at: valid_from.saturating_add(2),
            correction_evidence: None,
            confirmation_evidence: None,
            source_revision: Some(owner_revision.saturating_add(2)),
            last_used_at: 0,
        },
        governed_evidence_refs: vec![evidence_ref()],
        origin: LongTermMemoryVersionOrigin {
            valid_from,
            observed_at: valid_from.saturating_add(2),
            predecessor,
        },
        privacy_class: MemoryPrivacyClass::PublicRuntime,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        content_digest: String::new(),
    };
    material.content_digest = material
        .canonical_content_digest()
        .expect("canonical digest");
    material
}

#[test]
fn subject_visibility_policy_is_canonical_and_exact_subject_bound() {
    let only_a = MemorySubjectVisibilityPolicy::OnlySubjects(vec!["agent-a".into()]);
    assert_eq!(
        only_a
            .decision_for_subject("agent-a")
            .expect("canonical allow decision"),
        MemorySubjectVisibilityDecision::Allowed
    );
    assert_eq!(
        only_a
            .decision_for_subject("agent-b")
            .expect("canonical deny decision"),
        MemorySubjectVisibilityDecision::Denied
    );
    let hidden_b = MemorySubjectVisibilityPolicy::HiddenFromSubjects(vec!["agent-b".into()]);
    assert_eq!(
        hidden_b
            .decision_for_subject("agent-a")
            .expect("canonical hidden allow decision"),
        MemorySubjectVisibilityDecision::Allowed
    );
    assert_eq!(
        hidden_b
            .decision_for_subject("agent-b")
            .expect("canonical hidden deny decision"),
        MemorySubjectVisibilityDecision::Denied
    );

    for invalid in [
        MemorySubjectVisibilityPolicy::OnlySubjects(Vec::new()),
        MemorySubjectVisibilityPolicy::OnlySubjects(vec!["agent-b".into(), "agent-a".into()]),
        MemorySubjectVisibilityPolicy::OnlySubjects(vec!["agent-a".into(), "agent-a".into()]),
        MemorySubjectVisibilityPolicy::HiddenFromSubjects(vec![" agent-b".into()]),
        MemorySubjectVisibilityPolicy::HiddenFromSubjects(Vec::new()),
    ] {
        assert!(invalid.decision_for_subject("agent-a").is_err());
    }
    assert!(only_a.decision_for_subject(" agent-a").is_err());
}

#[test]
fn version_requires_confirmation_evidence_visibility_and_provenance() {
    let all = material(1, 10, None, "visibility-bound material");
    let mut only_a = all.clone();
    only_a.subject_visibility = MemorySubjectVisibilityPolicy::OnlySubjects(vec!["agent-a".into()]);
    only_a.content_digest = only_a
        .canonical_content_digest()
        .expect("visibility-bound digest");
    assert!(only_a.validate_contract().accepted);
    assert_ne!(all.content_digest, only_a.content_digest);

    let mut inferred = only_a.clone();
    inferred.governed_content.provenance = bm_core::memory::LongTermMemoryProvenance {
        source_authority: bm_core::memory::MemoryEvidenceAuthority::ModelInferred,
        semantic_judgment_source: Some(
            bm_core::memory::MemorySemanticJudgmentSource::LlmGovernance,
        ),
    };
    inferred.content_digest = inferred
        .canonical_content_digest()
        .expect("provenance-bound digest");
    assert!(inferred.validate_contract().accepted);
    assert_ne!(only_a.content_digest, inferred.content_digest);

    let mut missing = serde_json::to_value(&only_a).expect("material JSON");
    missing
        .as_object_mut()
        .expect("material object")
        .remove("subject_visibility");
    assert!(serde_json::from_value::<LongTermMemoryVersionMaterial>(missing).is_err());

    let mut previous = only_a.clone();
    previous.schema_version = 7;
    previous.content_digest = previous
        .canonical_content_digest()
        .expect("old schema still has deterministic bytes");
    assert!(!previous.validate_contract().accepted);

    let mut invalid = only_a;
    invalid.subject_visibility = MemorySubjectVisibilityPolicy::OnlySubjects(Vec::new());
    invalid.content_digest = invalid
        .canonical_content_digest()
        .expect("invalid payload still has bytes");
    assert!(!invalid.validate_contract().accepted);
}

#[test]
fn current_and_as_of_select_revision_exact_provenance() {
    let mut first = material(1, 10, None, "The user chose cn-east-2");
    first.governed_content.provenance = bm_core::memory::LongTermMemoryProvenance {
        source_authority: bm_core::memory::MemoryEvidenceAuthority::UserAsserted,
        semantic_judgment_source: None,
    };
    first.content_digest = first.canonical_content_digest().unwrap();
    let mut second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The model inferred cn-east-3",
    );
    second.governed_content.provenance = bm_core::memory::LongTermMemoryProvenance {
        source_authority: bm_core::memory::MemoryEvidenceAuthority::ModelInferred,
        semantic_judgment_source: Some(
            bm_core::memory::MemorySemanticJudgmentSource::LlmGovernance,
        ),
    };
    second.content_digest = second.canonical_content_digest().unwrap();
    let materials = vec![first, second];
    let transition = transition(1, 20, GovernedOwnerTermination::Revised, Some(2));
    let head = head(&materials, 2, None);

    let historical = select_long_term_version_as_of(
        &head,
        &materials,
        std::slice::from_ref(&transition),
        19,
        4,
        &[],
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        historical
            .material
            .governed_content
            .provenance
            .source_authority,
        bm_core::memory::MemoryEvidenceAuthority::UserAsserted
    );

    let current = select_long_term_version_current(&head, &materials, &[transition], 4, &[])
        .expect("current projection");
    assert_eq!(
        current
            .material
            .governed_content
            .provenance
            .source_authority,
        bm_core::memory::MemoryEvidenceAuthority::ModelInferred
    );
}

fn transition(
    predecessor: u64,
    terminated_at: u64,
    termination: GovernedOwnerTermination,
    successor: Option<u64>,
) -> GovernedOwnerTransition {
    GovernedOwnerTransition {
        predecessor: revision_ref(predecessor),
        terminated_at,
        termination,
        successor: successor.map(revision_ref),
    }
}

fn control_revision(
    revision_id: &str,
    operation: LongTermControlOperation,
    transition: GovernedOwnerTransition,
    predecessor: &LongTermMemoryVersionMaterial,
    successor: Option<&LongTermMemoryVersionMaterial>,
) -> LongTermMemoryControlRevision {
    let mut revision = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: revision_id.into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation,
        basis: if operation == LongTermControlOperation::Refresh {
            bm_core::memory::LongTermTransitionBasis::SourceGoverned {
                authoritative_sources: Vec::new(),
            }
        } else {
            bm_core::memory::LongTermTransitionBasis::ExplicitControl
        },
        invalidation_reason_code: None,
        transition,
        predecessor_material_digest: predecessor.content_digest.clone(),
        successor_material_digest: successor.map(|material| material.content_digest.clone()),
        governed_evidence_refs: Vec::new(),
        reason: "governed historical transition".into(),
        actor_subject_id: None,
        created_at: successor
            .map(|material| material.origin.valid_from)
            .unwrap_or(30),
        content_digest: String::new(),
    };
    revision.content_digest = revision
        .canonical_content_digest()
        .expect("control revision digest");
    revision.validate_contract().expect("control revision");
    revision
}

#[test]
fn shared_fact_material_rejects_a_subject_scoped_factual_owner() {
    let mut invalid = material(1, 10, None, "shared fact");
    invalid.factual_owner_id = "agent:alpha".to_string();
    invalid.content_digest = invalid
        .canonical_content_digest()
        .expect("digest for invalid owner fixture");

    assert!(!invalid.validate_contract().accepted);
}

fn exact_transition_binding(
    revision: &LongTermMemoryControlRevision,
) -> LongTermMemoryVersionTransitionBinding {
    LongTermMemoryVersionTransitionBinding::new(
        revision.transition.predecessor.clone(),
        scoped_long_term_control_storage_key(
            MEMORY_SPACE_ID,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            &revision.revision_id,
        )
        .expect("control key"),
        revision.content_digest.clone(),
    )
    .expect("exact transition binding")
}

fn transition_binding(
    transition: &GovernedOwnerTransition,
) -> LongTermMemoryVersionTransitionBinding {
    LongTermMemoryVersionTransitionBinding::new(
        transition.predecessor.clone(),
        format!(
            "scope:control:owner:{}:revision:{}",
            transition.predecessor.owner_ref.owner_id, transition.predecessor.owner_revision
        ),
        "a".repeat(64),
    )
    .expect("canonical transition binding")
}

fn head(
    materials: &[LongTermMemoryVersionMaterial],
    current_revision: u64,
    terminal_transition_ref: Option<GovernedOwnerRevisionRef>,
) -> LongTermMemoryHeadManifest {
    LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        owner_ref: owner_ref(),
        current_revision,
        retained_revision_digests: materials
            .iter()
            .map(|material| LongTermMemoryRetainedRevisionDigest {
                owner_revision: material.owner_revision,
                content_digest: material.content_digest.clone(),
            })
            .collect(),
        terminal_transition_ref,
        manifest_revision: current_revision,
    }
}

#[test]
fn as_of_selection_uses_the_exact_half_open_validity_interval() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let materials = vec![first, second];
    let transition = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let head = head(&materials, 2, None);

    assert!(select_long_term_version_as_of(
        &head,
        &materials,
        std::slice::from_ref(&transition),
        9,
        4,
        &[],
    )
    .expect("select before validity")
    .is_none());
    let first_projection = select_long_term_version_as_of(
        &head,
        &materials,
        std::slice::from_ref(&transition),
        19,
        4,
        &[],
    )
    .expect("select first interval")
    .expect("first projection");
    assert_eq!(first_projection.material.owner_revision, 1);
    assert_eq!(first_projection.validity.valid_from, 10);
    assert_eq!(first_projection.validity.valid_until, Some(20));
    assert_eq!(
        first_projection.validity.termination,
        Some(GovernedOwnerTermination::Corrected)
    );

    let second_projection =
        select_long_term_version_as_of(&head, &materials, &[transition], 20, 4, &[])
            .expect("select second interval")
            .expect("second projection");
    assert_eq!(second_projection.material.owner_revision, 2);
    assert_eq!(second_projection.validity.valid_from, 20);
    assert_eq!(second_projection.validity.valid_until, None);
}

#[test]
fn historical_authority_binds_exact_scope_material_control_and_complete_lineage() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let transition = transition(1, 20, GovernedOwnerTermination::Revised, Some(2));
    let control = control_revision(
        "refresh-state-1-r1",
        LongTermControlOperation::Refresh,
        transition.clone(),
        &first,
        Some(&second),
    );
    let materials = vec![first.clone(), second.clone()];
    let head = head(&materials, 2, None);
    let scope = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        7,
        std::slice::from_ref(&head),
        &materials,
        std::slice::from_ref(&transition),
        std::slice::from_ref(&exact_transition_binding(&control)),
        4,
        &[],
    )
    .expect("exact historical scope");

    assert!(build_long_term_historical_recall_authority(
        &scope,
        std::slice::from_ref(&head),
        &materials,
        std::slice::from_ref(&control),
        &owner_ref(),
        9,
        4,
        2,
        &[],
    )
    .expect("before first validity")
    .is_none());

    let predecessor = build_long_term_historical_recall_authority(
        &scope,
        std::slice::from_ref(&head),
        &materials,
        std::slice::from_ref(&control),
        &owner_ref(),
        19,
        4,
        2,
        &[],
    )
    .expect("historical authority")
    .expect("predecessor projection");
    assert_eq!(predecessor.projection().material.owner_revision, 1);
    assert!(predecessor.lineage_report().complete);
    assert_eq!(predecessor.lineage_report().manifest_revision, 7);
    assert_eq!(predecessor.lineage_report().items.len(), 2);
    assert_eq!(
        select_long_term_historical_recall_query_time([&predecessor], 5)
            .expect("historical logical frontier"),
        20
    );
    assert!(select_long_term_historical_recall_query_time([&predecessor], 0).is_err());
    let lifecycle = project_historical_long_term_recall_lifecycle_facts(&predecessor)
        .expect("historical lifecycle");
    let report = build_historical_dynamic_state_resolution_report(
        &lifecycle,
        30,
        19,
        GovernedRecallAuthorityGates {
            disclosure: GovernedRecallDisclosure::Allowed,
            required_premise: GovernedRequiredPremiseGate::NotApplicable,
            profile_budget_drop: GovernedProfileBudgetDrop::None,
        },
    )
    .expect("historical report");
    assert_eq!(
        report.as_of_decision.expect("as-of decision").eligibility,
        GovernedRecallEligibility::EligibleHistoricalAsOf
    );
    assert_eq!(
        report.current_decision.eligibility,
        GovernedRecallEligibility::Excluded
    );

    let current_interval = build_long_term_historical_recall_authority(
        &scope,
        std::slice::from_ref(&head),
        &materials,
        std::slice::from_ref(&control),
        &owner_ref(),
        20,
        4,
        2,
        &[],
    )
    .expect("current interval historical authority")
    .expect("current projection");
    assert_eq!(current_interval.projection().material.owner_revision, 2);

    assert!(build_long_term_historical_recall_authority(
        &scope,
        std::slice::from_ref(&head),
        &materials,
        std::slice::from_ref(&control),
        &owner_ref(),
        19,
        4,
        1,
        &[],
    )
    .is_err());
}

#[test]
fn historical_authority_rejects_privacy_drift_and_corrected_model_revival() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let mut private_second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    private_second.privacy_class = MemoryPrivacyClass::PrivateGarden;
    private_second.content_digest = private_second
        .canonical_content_digest()
        .expect("private successor digest");
    let revised = transition(1, 20, GovernedOwnerTermination::Revised, Some(2));
    let privacy_control = control_revision(
        "change-privacy-state-1-r1",
        LongTermControlOperation::ChangePrivacy,
        revised.clone(),
        &first,
        Some(&private_second),
    );
    let privacy_materials = vec![first.clone(), private_second];
    let privacy_head = head(&privacy_materials, 2, None);
    let privacy_scope = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        8,
        std::slice::from_ref(&privacy_head),
        &privacy_materials,
        std::slice::from_ref(&revised),
        std::slice::from_ref(&exact_transition_binding(&privacy_control)),
        4,
        &[],
    )
    .expect("privacy transition scope");
    assert!(build_long_term_historical_recall_authority(
        &privacy_scope,
        std::slice::from_ref(&privacy_head),
        &privacy_materials,
        std::slice::from_ref(&privacy_control),
        &owner_ref(),
        19,
        4,
        2,
        &[],
    )
    .is_err());

    let corrected_second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The corrected active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let corrected_control = control_revision(
        "correct-state-1-r1",
        LongTermControlOperation::Correct,
        corrected.clone(),
        &first,
        Some(&corrected_second),
    );
    let corrected_materials = vec![first, corrected_second];
    let corrected_head = head(&corrected_materials, 2, None);
    let corrected_scope = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        9,
        std::slice::from_ref(&corrected_head),
        &corrected_materials,
        std::slice::from_ref(&corrected),
        std::slice::from_ref(&exact_transition_binding(&corrected_control)),
        4,
        &[],
    )
    .expect("corrected scope");
    let corrected_authority = build_long_term_historical_recall_authority(
        &corrected_scope,
        std::slice::from_ref(&corrected_head),
        &corrected_materials,
        std::slice::from_ref(&corrected_control),
        &owner_ref(),
        19,
        4,
        2,
        &[],
    )
    .expect("corrected historical authority")
    .expect("corrected predecessor projection");
    let corrected_lifecycle =
        project_historical_long_term_recall_lifecycle_facts(&corrected_authority)
            .expect("corrected historical lifecycle");
    let corrected_report = build_historical_dynamic_state_resolution_report(
        &corrected_lifecycle,
        30,
        19,
        GovernedRecallAuthorityGates {
            disclosure: GovernedRecallDisclosure::Allowed,
            required_premise: GovernedRequiredPremiseGate::NotApplicable,
            profile_budget_drop: GovernedProfileBudgetDrop::None,
        },
    )
    .expect("corrected material produces a canonical exclusion report");
    let corrected_as_of = corrected_report
        .as_of_decision
        .expect("corrected as-of decision");
    assert_eq!(
        corrected_as_of.eligibility,
        GovernedRecallEligibility::Excluded
    );
    assert_eq!(
        corrected_as_of.primary_reason,
        Some(GovernedRecallEligibilityReason::Obsolete)
    );
}

#[test]
fn current_selection_preserves_exact_terminal_control_for_eligibility() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let active_head = head(&[first.clone(), second.clone()], 2, None);
    let active = select_long_term_version_current(
        &active_head,
        &[first.clone(), second],
        std::slice::from_ref(&corrected),
        4,
        &[],
    )
    .expect("active current projection");
    assert_eq!(active.material.owner_revision, 2);
    assert_eq!(active.validity.valid_until, None);

    let invalidated = transition(1, 30, GovernedOwnerTermination::Invalidated, None);
    let terminal_head = head(
        std::slice::from_ref(&first),
        1,
        Some(first.owner_revision_ref()),
    );
    let terminal = select_long_term_version_current(
        &terminal_head,
        &[first],
        std::slice::from_ref(&invalidated),
        4,
        &[],
    )
    .expect("terminal current projection");
    assert_eq!(terminal.material.owner_revision, 1);
    assert_eq!(terminal.validity.valid_until, Some(30));
    assert_eq!(
        terminal.validity.termination,
        Some(GovernedOwnerTermination::Invalidated)
    );
}

#[test]
fn governed_current_eligibility_is_derived_from_exact_long_term_owner_control() {
    let mut active = material(1, 10, None, "The active region is cn-east-2");
    active.governed_content.stale_hint = LongTermMemoryStaleHint::None;
    active.content_digest = active.canonical_content_digest().expect("active digest");
    let allowed = GovernedRecallAuthorityGates {
        disclosure: GovernedRecallDisclosure::Allowed,
        required_premise: GovernedRequiredPremiseGate::NotApplicable,
        profile_budget_drop: GovernedProfileBudgetDrop::None,
    };
    let active_head = head(std::slice::from_ref(&active), 1, None);
    let active_scope = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        1,
        std::slice::from_ref(&active_head),
        std::slice::from_ref(&active),
        &[],
        &[],
        4,
        &[],
    )
    .expect("active scope");
    let authority = build_long_term_current_recall_authority(
        &active_scope,
        &active_head,
        std::slice::from_ref(&active),
        &[],
        &[],
        &[],
        4,
        &[],
    )
    .expect("current authority");
    let current = project_current_long_term_recall_lifecycle_facts(&authority)
        .expect("current lifecycle facts");
    assert_eq!(
        decide_governed_recall_eligibility(
            &current,
            GovernedRecallTemporalQuery::Current { query_time: 30 },
            allowed.clone(),
        )
        .expect("current decision")
        .eligibility,
        GovernedRecallEligibility::EligibleCurrent
    );
    assert!(decide_governed_recall_eligibility(
        &current,
        GovernedRecallTemporalQuery::Current { query_time: 9 },
        allowed.clone(),
    )
    .is_err());

    let private_facts = project_current_long_term_recall_lifecycle_facts(&authority)
        .expect("private lifecycle facts");
    assert_eq!(
        decide_governed_recall_eligibility(
            &private_facts,
            GovernedRecallTemporalQuery::Current { query_time: 30 },
            GovernedRecallAuthorityGates {
                disclosure: GovernedRecallDisclosure::PrivacyBlocked,
                required_premise: GovernedRequiredPremiseGate::NotApplicable,
                profile_budget_drop: GovernedProfileBudgetDrop::None,
            },
        )
        .expect("privacy decision")
        .primary_reason,
        Some(GovernedRecallEligibilityReason::PrivacyBlocked)
    );
}

#[test]
fn governed_current_authority_accepts_exact_cross_owner_supersede_dependency() {
    let predecessor = material(1, 10, None, "The active region is cn-east-2");
    let mut successor = material(
        1,
        20,
        Some(predecessor.owner_revision_ref()),
        "A replacement owner now governs the active region",
    );
    successor.owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "replacement-state-1");
    successor.content_digest = successor
        .canonical_content_digest()
        .expect("successor digest");
    let transition = GovernedOwnerTransition {
        predecessor: predecessor.owner_revision_ref(),
        terminated_at: 20,
        termination: GovernedOwnerTermination::Superseded,
        successor: Some(successor.owner_revision_ref()),
    };
    let mut control = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "supersede-state-1-r1".into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation: LongTermControlOperation::Supersede,
        basis: bm_core::memory::LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition: transition.clone(),
        predecessor_material_digest: predecessor.content_digest.clone(),
        successor_material_digest: Some(successor.content_digest.clone()),
        governed_evidence_refs: Vec::new(),
        reason: "replace the governed owner".into(),
        actor_subject_id: None,
        created_at: 20,
        content_digest: String::new(),
    };
    control.content_digest = control.canonical_content_digest().expect("control digest");
    control.validate_contract().expect("control contract");
    let control_key = scoped_long_term_control_storage_key(
        MEMORY_SPACE_ID,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &control.revision_id,
    )
    .expect("control key");
    let binding = LongTermMemoryVersionTransitionBinding::new(
        predecessor.owner_revision_ref(),
        control_key,
        control.content_digest.clone(),
    )
    .expect("control binding");
    let predecessor_head = head(
        std::slice::from_ref(&predecessor),
        1,
        Some(predecessor.owner_revision_ref()),
    );
    let successor_head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        owner_ref: successor.owner_ref.clone(),
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: successor.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let scope = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        2,
        &[predecessor_head.clone(), successor_head.clone()],
        &[predecessor.clone(), successor.clone()],
        std::slice::from_ref(&transition),
        std::slice::from_ref(&binding),
        4,
        &[],
    )
    .expect("cross-owner scope");
    let authority = build_long_term_current_recall_authority(
        &scope,
        &predecessor_head,
        std::slice::from_ref(&predecessor),
        std::slice::from_ref(&successor_head),
        std::slice::from_ref(&successor),
        std::slice::from_ref(&control),
        4,
        &[],
    )
    .expect("cross-owner current authority");
    let facts = project_current_long_term_recall_lifecycle_facts(&authority)
        .expect("superseded lifecycle facts");
    let report = build_current_dynamic_state_resolution_report(
        &facts,
        30,
        GovernedRecallAuthorityGates {
            disclosure: GovernedRecallDisclosure::Allowed,
            required_premise: GovernedRequiredPremiseGate::NotApplicable,
            profile_budget_drop: GovernedProfileBudgetDrop::None,
        },
    )
    .expect("superseded dynamic-state report");
    assert_eq!(report.validity, authority.projection().validity);
    assert_eq!(
        report.predecessor,
        authority.projection().validity.predecessor
    );
    assert_eq!(report.successor, authority.projection().validity.successor);
    assert_eq!(
        report.current_decision.owner_revision_ref,
        predecessor.owner_revision_ref()
    );
    assert_eq!(
        report.current_decision.primary_reason,
        Some(GovernedRecallEligibilityReason::Superseded)
    );
    assert!(report.as_of_decision.is_none());
    assert_eq!(report.conflict_count, 0);
    assert_eq!(report.unknown_count, 0);

    assert!(build_long_term_current_recall_authority(
        &scope,
        &predecessor_head,
        std::slice::from_ref(&predecessor),
        &[],
        std::slice::from_ref(&successor),
        std::slice::from_ref(&control),
        4,
        &[],
    )
    .is_err());
    assert!(build_long_term_current_recall_authority(
        &scope,
        &predecessor_head,
        std::slice::from_ref(&predecessor),
        std::slice::from_ref(&successor_head),
        &[],
        std::slice::from_ref(&control),
        4,
        &[],
    )
    .is_err());
    let mut extra_dependency = successor.clone();
    extra_dependency.owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "unexpected-state-1");
    extra_dependency.content_digest = extra_dependency
        .canonical_content_digest()
        .expect("extra dependency digest");
    assert!(build_long_term_current_recall_authority(
        &scope,
        &predecessor_head,
        std::slice::from_ref(&predecessor),
        std::slice::from_ref(&successor_head),
        &[successor.clone(), extra_dependency],
        std::slice::from_ref(&control),
        4,
        &[],
    )
    .is_err());
    let mut missing_successor_head_binding = scope.clone();
    missing_successor_head_binding
        .head_bindings
        .retain(|head_binding| head_binding.owner_ref != successor.owner_ref);
    missing_successor_head_binding.head_count -= 1;
    assert!(build_long_term_current_recall_authority(
        &missing_successor_head_binding,
        &predecessor_head,
        std::slice::from_ref(&predecessor),
        std::slice::from_ref(&successor_head),
        std::slice::from_ref(&successor),
        std::slice::from_ref(&control),
        4,
        &[],
    )
    .is_err());
    let mut wrong_control_binding = scope.clone();
    wrong_control_binding.transition_bindings[0].control_revision_content_digest = "b".repeat(64);
    assert!(build_long_term_current_recall_authority(
        &wrong_control_binding,
        &predecessor_head,
        std::slice::from_ref(&predecessor),
        std::slice::from_ref(&successor_head),
        std::slice::from_ref(&successor),
        std::slice::from_ref(&control),
        4,
        &[],
    )
    .is_err());
    let mut over_cap_successor_head = successor_head.clone();
    over_cap_successor_head.current_revision = 2;
    over_cap_successor_head
        .retained_revision_digests
        .push(LongTermMemoryRetainedRevisionDigest {
            owner_revision: 2,
            content_digest: "e".repeat(64),
        });
    over_cap_successor_head.manifest_revision = 2;
    let mut over_cap_scope = scope.clone();
    let successor_binding = over_cap_scope
        .head_bindings
        .iter_mut()
        .find(|head_binding| head_binding.owner_ref == successor.owner_ref)
        .expect("successor binding");
    *successor_binding =
        bm_core::memory::LongTermMemoryVersionHeadBinding::from_head(&over_cap_successor_head)
            .expect("over-cap successor binding");
    over_cap_scope.head_bindings.sort();
    over_cap_scope.material_count += 1;
    assert!(build_long_term_current_recall_authority(
        &over_cap_scope,
        &predecessor_head,
        std::slice::from_ref(&predecessor),
        std::slice::from_ref(&over_cap_successor_head),
        std::slice::from_ref(&successor),
        std::slice::from_ref(&control),
        1,
        &[],
    )
    .is_err());
}

#[test]
fn long_term_version_material_binds_origin_authority_fields_and_digest() {
    let material = material(1, 10, None, "The active region is cn-east-2");
    assert!(material.validate_contract().accepted);
    assert_eq!(material.origin.valid_from, 10);
    assert_eq!(material.origin.observed_at, 12);
    assert_eq!(material.origin.predecessor, None);

    let mut drifted = material;
    drifted.governed_content.content.push_str(" changed");
    assert!(!drifted.validate_contract().accepted);
}

#[test]
fn lifecycle_transition_does_not_rewrite_immutable_predecessor_material() {
    let predecessor = material(1, 10, None, "The active region is cn-east-2");
    let predecessor_digest = predecessor.content_digest.clone();
    let successor = material(
        2,
        20,
        Some(predecessor.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));

    assert!(
        corrected
            .validate_contract(&predecessor, Some(&successor))
            .accepted
    );
    assert_eq!(predecessor.content_digest, predecessor_digest);
    assert!(predecessor.validate_contract().accepted);
    assert!(successor.validate_contract().accepted);
}

#[test]
fn owner_transition_requires_exact_successor_and_contiguous_validity_origin() {
    let predecessor = material(1, 10, None, "The active region is cn-east-2");
    let exact_successor = material(
        2,
        20,
        Some(predecessor.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    assert!(
        corrected
            .validate_contract(&predecessor, Some(&exact_successor))
            .accepted
    );

    let discontinuous_successor = material(
        2,
        21,
        Some(predecessor.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    assert!(
        !corrected
            .validate_contract(&predecessor, Some(&discontinuous_successor))
            .accepted
    );

    let terminal_with_successor = transition(1, 20, GovernedOwnerTermination::Invalidated, Some(2));
    assert!(
        !terminal_with_successor
            .validate_contract(&predecessor, Some(&exact_successor))
            .accepted
    );
}

#[test]
fn superseded_transition_requires_a_cross_owner_revision_one_successor() {
    let predecessor = material(1, 10, None, "The active region is cn-east-2");
    let mut cross_owner_successor = material(
        1,
        20,
        Some(predecessor.owner_revision_ref()),
        "A replacement owner now governs the active region",
    );
    cross_owner_successor.owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "replacement-state-1");
    cross_owner_successor.content_digest = cross_owner_successor
        .canonical_content_digest()
        .expect("cross-owner successor digest");
    let superseded = GovernedOwnerTransition {
        predecessor: predecessor.owner_revision_ref(),
        terminated_at: 20,
        termination: GovernedOwnerTermination::Superseded,
        successor: Some(cross_owner_successor.owner_revision_ref()),
    };

    assert!(
        superseded
            .validate_contract(&predecessor, Some(&cross_owner_successor))
            .accepted
    );

    let mut wrong_revision = cross_owner_successor;
    wrong_revision.owner_revision = 2;
    wrong_revision.content_digest = wrong_revision
        .canonical_content_digest()
        .expect("wrong revision digest");
    assert!(
        !superseded
            .validate_contract(&predecessor, Some(&wrong_revision))
            .accepted
    );
}

#[test]
fn active_head_requires_exact_material_and_transition_closure() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let manifest = head(&[first.clone(), second.clone()], 2, None);

    assert!(
        validate_long_term_version_head_closure(
            &manifest,
            &[first.clone(), second.clone()],
            std::slice::from_ref(&corrected),
            2,
            &[],
        )
        .accepted
    );
    assert!(
        !validate_long_term_version_head_closure(
            &manifest,
            std::slice::from_ref(&second),
            std::slice::from_ref(&corrected),
            2,
            &[],
        )
        .accepted
    );
    assert!(
        !validate_long_term_version_head_closure(&manifest, &[first, second], &[], 2, &[],)
            .accepted
    );
}

#[test]
fn terminal_head_must_reference_its_exact_append_only_transition() {
    let material = material(1, 10, None, "The active region is cn-east-2");
    let invalidated = transition(1, 20, GovernedOwnerTermination::Invalidated, None);
    let terminal_head = head(
        std::slice::from_ref(&material),
        1,
        Some(material.owner_revision_ref()),
    );

    assert!(
        validate_long_term_version_head_closure(
            &terminal_head,
            std::slice::from_ref(&material),
            std::slice::from_ref(&invalidated),
            1,
            &[],
        )
        .accepted
    );

    let missing_ref = head(std::slice::from_ref(&material), 1, None);
    assert!(
        !validate_long_term_version_head_closure(
            &missing_ref,
            std::slice::from_ref(&material),
            std::slice::from_ref(&invalidated),
            1,
            &[],
        )
        .accepted
    );

    let wrong_ref = head(std::slice::from_ref(&material), 1, Some(revision_ref(2)));
    assert!(
        !validate_long_term_version_head_closure(
            &wrong_ref,
            std::slice::from_ref(&material),
            std::slice::from_ref(&invalidated),
            1,
            &[],
        )
        .accepted
    );
}

#[test]
fn scope_manifest_requires_exact_heads_materials_and_transitions() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let corrected_binding = transition_binding(&corrected);
    let head = head(&[first.clone(), second.clone()], 2, None);
    let manifest = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        1,
        std::slice::from_ref(&head),
        &[first.clone(), second.clone()],
        std::slice::from_ref(&corrected),
        std::slice::from_ref(&corrected_binding),
        2,
        &[],
    )
    .expect("exact scope manifest");

    assert!(
        manifest
            .validate_exact(
                std::slice::from_ref(&head),
                &[first.clone(), second.clone()],
                std::slice::from_ref(&corrected),
                std::slice::from_ref(&corrected_binding),
                2,
                &[],
            )
            .accepted
    );
    assert!(
        !manifest
            .validate_exact(
                std::slice::from_ref(&head),
                std::slice::from_ref(&second),
                std::slice::from_ref(&corrected),
                std::slice::from_ref(&corrected_binding),
                2,
                &[],
            )
            .accepted
    );
}

#[test]
fn scope_manifest_rejects_an_extra_unreferenced_material() {
    let retained = material(1, 10, None, "The active region is cn-east-2");
    let head = head(std::slice::from_ref(&retained), 1, None);
    let manifest = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        1,
        std::slice::from_ref(&head),
        std::slice::from_ref(&retained),
        &[],
        &[],
        2,
        &[],
    )
    .expect("single-revision scope manifest");
    let extra = material(
        2,
        20,
        Some(retained.owner_revision_ref()),
        "Unreferenced material must not survive exact closure",
    );

    assert!(
        !manifest
            .validate_exact(
                std::slice::from_ref(&head),
                &[retained, extra],
                &[],
                &[],
                2,
                &[],
            )
            .accepted
    );
}

#[test]
fn head_and_scope_manifest_enforce_profile_retention_bound() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let corrected_binding = transition_binding(&corrected);
    let head = head(&[first.clone(), second.clone()], 2, None);

    assert!(
        !validate_long_term_version_head_closure(
            &head,
            &[first.clone(), second.clone()],
            std::slice::from_ref(&corrected),
            1,
            &[],
        )
        .accepted
    );
    assert!(LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        1,
        std::slice::from_ref(&head),
        &[first, second],
        std::slice::from_ref(&corrected),
        std::slice::from_ref(&corrected_binding),
        1,
        &[],
    )
    .is_err());
}

#[test]
fn scope_manifest_is_a_known_key_root_for_heads_and_existing_control_records() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let corrected_binding = transition_binding(&corrected);
    let head = head(&[first.clone(), second.clone()], 2, None);

    let manifest = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        1,
        std::slice::from_ref(&head),
        &[first, second],
        std::slice::from_ref(&corrected),
        std::slice::from_ref(&corrected_binding),
        2,
        &[],
    )
    .expect("addressable scope manifest");

    assert_eq!(
        manifest.physical_key,
        long_term_version_scope_manifest_key(MEMORY_SPACE_ID, FACTUAL_OWNER_ID)
            .expect("scope manifest key")
    );
    assert_eq!(manifest.head_bindings.len(), 1);
    assert_eq!(manifest.head_bindings[0].owner_ref, owner_ref());
    assert_eq!(
        manifest.head_bindings[0].head_physical_key,
        long_term_version_head_key(MEMORY_SPACE_ID, FACTUAL_OWNER_ID, &owner_ref())
            .expect("head key")
    );
    assert_eq!(
        manifest.head_bindings[0].head_manifest_revision,
        head.manifest_revision
    );
    assert_eq!(
        manifest.transition_bindings,
        vec![corrected_binding.clone()]
    );

    let mut drifted = manifest;
    drifted.head_bindings[0].head_content_digest = "b".repeat(64);
    assert!(
        !drifted
            .validate_exact(
                std::slice::from_ref(&head),
                &[
                    material(1, 10, None, "The active region is cn-east-2"),
                    material(
                        2,
                        20,
                        Some(revision_ref(1)),
                        "The active region is cn-east-3",
                    ),
                ],
                std::slice::from_ref(&corrected),
                std::slice::from_ref(&corrected_binding),
                2,
                &[],
            )
            .accepted
    );
}

#[test]
fn scope_manifest_rejects_missing_or_extra_control_transition_binding() {
    let first = material(1, 10, None, "The active region is cn-east-2");
    let second = material(
        2,
        20,
        Some(first.owner_revision_ref()),
        "The active region is cn-east-3",
    );
    let corrected = transition(1, 20, GovernedOwnerTermination::Corrected, Some(2));
    let head = head(&[first.clone(), second.clone()], 2, None);

    assert!(LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        1,
        std::slice::from_ref(&head),
        &[first.clone(), second.clone()],
        std::slice::from_ref(&corrected),
        &[],
        2,
        &[],
    )
    .is_err());

    let expected = transition_binding(&corrected);
    let extra = LongTermMemoryVersionTransitionBinding::new(
        revision_ref(2),
        "scope:control:extra".to_string(),
        "c".repeat(64),
    )
    .expect("syntactically canonical extra binding");
    assert!(LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        1,
        std::slice::from_ref(&head),
        &[first, second],
        std::slice::from_ref(&corrected),
        &[expected, extra],
        2,
        &[],
    )
    .is_err());
}

#[test]
fn long_term_version_keys_bind_space_factual_owner_and_revision() {
    let owner = owner_ref();
    let material_1 =
        long_term_version_material_key(MEMORY_SPACE_ID, FACTUAL_OWNER_ID, &owner, 1).expect("key");
    let material_2 =
        long_term_version_material_key(MEMORY_SPACE_ID, FACTUAL_OWNER_ID, &owner, 2).expect("key");
    let other_subject =
        long_term_version_material_key(MEMORY_SPACE_ID, "subject-2", &owner, 1).expect("key");
    let head = long_term_version_head_key(MEMORY_SPACE_ID, FACTUAL_OWNER_ID, &owner).expect("key");
    let scope =
        long_term_version_scope_manifest_key(MEMORY_SPACE_ID, FACTUAL_OWNER_ID).expect("key");
    let other_scope =
        long_term_version_scope_manifest_key(MEMORY_SPACE_ID, "subject-2").expect("key");
    assert_ne!(material_1, material_2);
    assert_ne!(material_1, other_subject);
    assert_ne!(material_1, head);
    assert_ne!(scope, other_scope);
}

#[test]
fn purged_successor_golden_vector_k1_and_k2_accept_and_single_byte_tamper_rejects() {
    // Independent hardcoded golden SHA-256 literal digests for purged cross-owner successor B rev1 & rev2.
    const GOLDEN_SUCC_REV1_DIGEST: &str =
        "1111111111111111111111111111111111111111111111111111111111111111";
    const GOLDEN_SUCC_REV2_DIGEST: &str =
        "2222222222222222222222222222222222222222222222222222222222222222";
    const GOLDEN_TAMPERED_DIGEST: &str =
        "1111111111111111111111111111111111111111111111111111111111111110";

    let pred = material(1, 10, None, "Golden predecessor fact A");
    let succ_owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "golden-succ-b");
    let succ_rev1 = GovernedOwnerRevisionRef::try_new(succ_owner.clone(), 1).unwrap();
    let succ_rev2 = GovernedOwnerRevisionRef::try_new(succ_owner.clone(), 2).unwrap();

    let mut supersede_rev = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "golden-rev-supersede-a-to-b".into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation: LongTermControlOperation::Supersede,
        basis: LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition: GovernedOwnerTransition {
            predecessor: pred.owner_revision_ref(),
            terminated_at: 20,
            termination: GovernedOwnerTermination::Superseded,
            successor: Some(succ_rev1.clone()),
        },
        predecessor_material_digest: pred.content_digest.clone(),
        successor_material_digest: Some(GOLDEN_SUCC_REV1_DIGEST.into()),
        governed_evidence_refs: Vec::new(),
        reason: "golden supersede".into(),
        actor_subject_id: Some("subject:owner".into()),
        created_at: 20,
        content_digest: String::new(),
    };
    supersede_rev.content_digest = supersede_rev.canonical_content_digest().unwrap();

    // Case k = 1: Supersede(A -> B rev1) -> Delete(B rev1)
    let mut del_b_rev1 = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "golden-rev-delete-b-1".into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation: LongTermControlOperation::Delete,
        basis: LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition: GovernedOwnerTransition {
            predecessor: succ_rev1.clone(),
            terminated_at: 30,
            termination: GovernedOwnerTermination::Deleted,
            successor: None,
        },
        predecessor_material_digest: GOLDEN_SUCC_REV1_DIGEST.into(),
        successor_material_digest: None,
        governed_evidence_refs: Vec::new(),
        reason: "golden delete".into(),
        actor_subject_id: Some("subject:owner".into()),
        created_at: 30,
        content_digest: String::new(),
    };
    del_b_rev1.content_digest = del_b_rev1.canonical_content_digest().unwrap();

    let tomb_k1 = LongTermMemoryTombstone {
        schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
        tombstone_id: "golden-tomb-b-k1".into(),
        record_id: succ_owner.owner_id.clone(),
        operation: LongTermControlOperation::Delete,
        last_owner_revision: 1,
        last_source_revision: None,
        previous_digest: GOLDEN_SUCC_REV1_DIGEST.into(),
        source_scope: LongTermTombstoneScope::User,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        privacy_class: MemoryPrivacyClass::PublicRuntime,
        has_perception_sources: false,
        purged_control_revision_ids: vec![del_b_rev1.revision_id.clone()],
        reason: "golden delete".into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        actor_subject_id: Some("subject:owner".into()),
        memory_space_id: MEMORY_SPACE_ID.into(),
        created_at: 30,
    };

    let proof_k1 = VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &tomb_k1,
        std::slice::from_ref(&del_b_rev1),
    )
    .expect("golden k=1 proof accepted");

    let pred_head = head(
        std::slice::from_ref(&pred),
        1,
        Some(pred.owner_revision_ref()),
    );
    let binding = exact_transition_binding(&supersede_rev);
    let scope = LongTermMemoryVersionScopeManifest::build(
        MEMORY_SPACE_ID,
        FACTUAL_OWNER_ID,
        3,
        std::slice::from_ref(&pred_head),
        std::slice::from_ref(&pred),
        std::slice::from_ref(&supersede_rev.transition),
        std::slice::from_ref(&binding),
        4,
        std::slice::from_ref(&proof_k1),
    )
    .expect("scope build with purged successor");
    assert!(
        scope
            .validate_exact(
                std::slice::from_ref(&pred_head),
                std::slice::from_ref(&pred),
                std::slice::from_ref(&supersede_rev.transition),
                std::slice::from_ref(&binding),
                4,
                std::slice::from_ref(&proof_k1),
            )
            .accepted
    );
    // Missing proof must fail closed.
    assert!(
        !scope
            .validate_exact(
                std::slice::from_ref(&pred_head),
                std::slice::from_ref(&pred),
                std::slice::from_ref(&supersede_rev.transition),
                std::slice::from_ref(&binding),
                4,
                &[],
            )
            .accepted
    );

    let curr = build_long_term_current_recall_authority(
        &scope,
        &pred_head,
        std::slice::from_ref(&pred),
        &[],
        &[],
        std::slice::from_ref(&supersede_rev),
        4,
        std::slice::from_ref(&proof_k1),
    )
    .expect("current recall authority accepts verified purged successor");
    assert_eq!(
        curr.projection().validity.successor,
        Some(succ_rev1.clone())
    );
    let hist = build_long_term_historical_recall_authority(
        &scope,
        std::slice::from_ref(&pred_head),
        std::slice::from_ref(&pred),
        std::slice::from_ref(&supersede_rev),
        &owner_ref(),
        15,
        4,
        4,
        std::slice::from_ref(&proof_k1),
    )
    .expect("historical authority with k=1 purged successor")
    .expect("projection in [10, 20)");
    assert!(hist.lineage_report().complete);
    assert_eq!(hist.purged_lineage_successors().len(), 1);

    // Case k = 2: Supersede(A -> B rev1) -> Correct(B rev1 -> B rev2) -> ForgetByQuery(B rev2)
    let mut correct_b_1_to_2 = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "golden-rev-correct-b-1-to-2".into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation: LongTermControlOperation::Correct,
        basis: LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition: GovernedOwnerTransition {
            predecessor: succ_rev1.clone(),
            terminated_at: 25,
            termination: GovernedOwnerTermination::Corrected,
            successor: Some(succ_rev2.clone()),
        },
        predecessor_material_digest: GOLDEN_SUCC_REV1_DIGEST.into(),
        successor_material_digest: Some(GOLDEN_SUCC_REV2_DIGEST.into()),
        governed_evidence_refs: Vec::new(),
        reason: "golden correct".into(),
        actor_subject_id: Some("subject:owner".into()),
        created_at: 25,
        content_digest: String::new(),
    };
    correct_b_1_to_2.content_digest = correct_b_1_to_2.canonical_content_digest().unwrap();

    let mut forget_b_rev2 = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "golden-rev-forget-b-2".into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation: LongTermControlOperation::ForgetByQuery,
        basis: LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition: GovernedOwnerTransition {
            predecessor: succ_rev2,
            terminated_at: 35,
            termination: GovernedOwnerTermination::Forgotten,
            successor: None,
        },
        predecessor_material_digest: GOLDEN_SUCC_REV2_DIGEST.into(),
        successor_material_digest: None,
        governed_evidence_refs: Vec::new(),
        reason: "golden forget".into(),
        actor_subject_id: Some("subject:owner".into()),
        created_at: 35,
        content_digest: String::new(),
    };
    forget_b_rev2.content_digest = forget_b_rev2.canonical_content_digest().unwrap();

    let tomb_k2 = LongTermMemoryTombstone {
        schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
        tombstone_id: "golden-tomb-b-k2".into(),
        record_id: succ_owner.owner_id.clone(),
        operation: LongTermControlOperation::ForgetByQuery,
        last_owner_revision: 2,
        last_source_revision: None,
        previous_digest: GOLDEN_SUCC_REV2_DIGEST.into(),
        source_scope: LongTermTombstoneScope::User,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        privacy_class: MemoryPrivacyClass::PublicRuntime,
        has_perception_sources: false,
        purged_control_revision_ids: vec![
            correct_b_1_to_2.revision_id.clone(),
            forget_b_rev2.revision_id.clone(),
        ],
        reason: "golden forget".into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        actor_subject_id: Some("subject:owner".into()),
        memory_space_id: MEMORY_SPACE_ID.into(),
        created_at: 35,
    };
    let proof_k2 = VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &tomb_k2,
        &[correct_b_1_to_2.clone(), forget_b_rev2.clone()],
    )
    .expect("golden k=2 proof accepted");
    assert_eq!(
        proof_k2.tombstone_operation(),
        LongTermControlOperation::ForgetByQuery
    );

    // Single-byte tamper negatives:
    // 1. Empty control revisions for k=1 rejected (no exemption).
    assert!(
        VerifiedPurgedCrossOwnerSuccessor::verify(&supersede_rev, &pred, &tomb_k1, &[]).is_err()
    );
    // 2. Single-byte flipped successor_material_digest on supersede rejected.
    let mut bad_sup = supersede_rev.clone();
    bad_sup.successor_material_digest = Some(GOLDEN_TAMPERED_DIGEST.into());
    bad_sup.content_digest = bad_sup.canonical_content_digest().unwrap();
    assert!(VerifiedPurgedCrossOwnerSuccessor::verify(
        &bad_sup,
        &pred,
        &tomb_k1,
        std::slice::from_ref(&del_b_rev1)
    )
    .is_err());
    // 3. Single-byte flipped intermediate successor digest in k=2 rejected.
    let mut bad_mid = correct_b_1_to_2.clone();
    bad_mid.successor_material_digest = Some(GOLDEN_TAMPERED_DIGEST.into());
    bad_mid.content_digest = bad_mid.canonical_content_digest().unwrap();
    assert!(VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &tomb_k2,
        &[bad_mid, forget_b_rev2.clone()]
    )
    .is_err());
    // 4. Wrong tombstone operation (Supersede instead of Delete/ForgetByQuery) rejected.
    let mut bad_op = tomb_k1.clone();
    bad_op.operation = LongTermControlOperation::Supersede;
    bad_op.purged_control_revision_ids.clear();
    assert!(VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &bad_op,
        std::slice::from_ref(&del_b_rev1)
    )
    .is_err());
    // 5. Non-monotonic tombstone timestamp (created_at == superseded_at) rejected.
    let mut bad_ts = tomb_k1.clone();
    bad_ts.created_at = 20;
    assert!(VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &bad_ts,
        std::slice::from_ref(&del_b_rev1)
    )
    .is_err());
    // 6. Single-byte flipped tombstone.previous_digest in k=2 rejected.
    let mut bad_tomb_digest = tomb_k2.clone();
    bad_tomb_digest.previous_digest = GOLDEN_TAMPERED_DIGEST.into();
    assert!(VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &bad_tomb_digest,
        &[correct_b_1_to_2.clone(), forget_b_rev2.clone()]
    )
    .is_err());
    // 7. Swapped purged_control_revision_ids order [forget, correct] rejected.
    let mut bad_order = tomb_k2.clone();
    bad_order.purged_control_revision_ids.reverse();
    assert!(VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &bad_order,
        &[correct_b_1_to_2.clone(), forget_b_rev2.clone()]
    )
    .is_err());
    // 8. Forbidden intermediate operation (Supersede in k=2 step 0) rejected.
    let mut bad_inter_op = correct_b_1_to_2.clone();
    bad_inter_op.operation = LongTermControlOperation::Supersede;
    bad_inter_op.transition.termination = GovernedOwnerTermination::Superseded;
    bad_inter_op.content_digest = bad_inter_op.canonical_content_digest().unwrap();
    assert!(VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &tomb_k2,
        &[bad_inter_op, forget_b_rev2.clone()]
    )
    .is_err());
    // 9. Privacy upgrade mismatch on purged successor rejected in historical recall.
    let mut private_tomb = tomb_k1.clone();
    private_tomb.privacy_class = MemoryPrivacyClass::PrivateGarden;
    let private_proof = VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &private_tomb,
        std::slice::from_ref(&del_b_rev1),
    )
    .expect("private tombstone proof itself is cryptographically valid");
    assert!(build_long_term_historical_recall_authority(
        &scope,
        std::slice::from_ref(&pred_head),
        std::slice::from_ref(&pred),
        std::slice::from_ref(&supersede_rev),
        &owner_ref(),
        15,
        4,
        4,
        std::slice::from_ref(&private_proof),
    )
    .is_err());
    // 10. Non-monotonic ChangePrivacy on purged successor sets crossed_privacy_boundary
    //     and rejects historical recall even when terminal privacy_class matches predecessor.
    let mut change_priv_b = correct_b_1_to_2.clone();
    change_priv_b.operation = LongTermControlOperation::ChangePrivacy;
    change_priv_b.transition.termination = GovernedOwnerTermination::Revised;
    change_priv_b.content_digest = change_priv_b.canonical_content_digest().unwrap();
    let crossed_proof = VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &tomb_k2,
        &[change_priv_b, forget_b_rev2],
    )
    .expect("ChangePrivacy + ForgetByQuery chain is cryptographically valid");
    assert!(crossed_proof.crossed_privacy_boundary());
    assert_eq!(crossed_proof.privacy_class(), pred.privacy_class);
    assert!(build_long_term_historical_recall_authority(
        &scope,
        std::slice::from_ref(&pred_head),
        std::slice::from_ref(&pred),
        std::slice::from_ref(&supersede_rev),
        &owner_ref(),
        15,
        4,
        4,
        std::slice::from_ref(&crossed_proof),
    )
    .is_err());
}

#[test]
fn purged_successor_scope_builder_rejects_cross_component_live_head_collision() {
    let pred = material(1, 10, None, "Component 1 predecessor A");
    let mut succ_mat = material(1, 20, Some(pred.owner_revision_ref()), "Colliding live B");
    succ_mat.owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "colliding-b");
    succ_mat.content_digest = succ_mat.canonical_content_digest().unwrap();

    let mut supersede_rev = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "rev-sup-collide".into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation: LongTermControlOperation::Supersede,
        basis: LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition: GovernedOwnerTransition {
            predecessor: pred.owner_revision_ref(),
            terminated_at: 20,
            termination: GovernedOwnerTermination::Superseded,
            successor: Some(succ_mat.owner_revision_ref()),
        },
        predecessor_material_digest: pred.content_digest.clone(),
        successor_material_digest: Some(succ_mat.content_digest.clone()),
        governed_evidence_refs: Vec::new(),
        reason: "supersede".into(),
        actor_subject_id: Some("subject:owner".into()),
        created_at: 20,
        content_digest: String::new(),
    };
    supersede_rev.content_digest = supersede_rev.canonical_content_digest().unwrap();

    let mut del_b = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "rev-del-collide".into(),
        memory_space_id: MEMORY_SPACE_ID.into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        operation: LongTermControlOperation::Delete,
        basis: LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition: GovernedOwnerTransition {
            predecessor: succ_mat.owner_revision_ref(),
            terminated_at: 30,
            termination: GovernedOwnerTermination::Deleted,
            successor: None,
        },
        predecessor_material_digest: succ_mat.content_digest.clone(),
        successor_material_digest: None,
        governed_evidence_refs: Vec::new(),
        reason: "delete".into(),
        actor_subject_id: Some("subject:owner".into()),
        created_at: 30,
        content_digest: String::new(),
    };
    del_b.content_digest = del_b.canonical_content_digest().unwrap();

    let tomb = LongTermMemoryTombstone {
        schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
        tombstone_id: "tomb-collide".into(),
        record_id: succ_mat.owner_ref.owner_id.clone(),
        operation: LongTermControlOperation::Delete,
        last_owner_revision: 1,
        last_source_revision: None,
        previous_digest: succ_mat.content_digest.clone(),
        source_scope: LongTermTombstoneScope::User,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        privacy_class: MemoryPrivacyClass::PublicRuntime,
        has_perception_sources: false,
        purged_control_revision_ids: vec![del_b.revision_id.clone()],
        reason: "delete".into(),
        factual_owner_id: FACTUAL_OWNER_ID.into(),
        actor_subject_id: Some("subject:owner".into()),
        memory_space_id: MEMORY_SPACE_ID.into(),
        created_at: 30,
    };
    let proof = VerifiedPurgedCrossOwnerSuccessor::verify(
        &supersede_rev,
        &pred,
        &tomb,
        std::slice::from_ref(&del_b),
    )
    .expect("valid proof");

    let pred_head = head(
        std::slice::from_ref(&pred),
        1,
        Some(pred.owner_revision_ref()),
    );
    let mut succ_head = head(std::slice::from_ref(&succ_mat), 1, None);
    succ_head.owner_ref = succ_mat.owner_ref.clone();

    let mut builder =
        LongTermMemoryVersionScopeBuilder::new(MEMORY_SPACE_ID, FACTUAL_OWNER_ID, 2, 4)
            .expect("builder");
    builder
        .observe_component(
            std::slice::from_ref(&pred_head),
            std::slice::from_ref(&pred),
            std::slice::from_ref(&supersede_rev.transition),
            std::slice::from_ref(&exact_transition_binding(&supersede_rev)),
            std::slice::from_ref(&proof),
        )
        .expect("component 1 ok");
    builder
        .observe_component(
            std::slice::from_ref(&succ_head),
            std::slice::from_ref(&succ_mat),
            &[],
            &[],
            &[],
        )
        .expect("component 2 ok individually");
    assert!(
        builder.finish().is_err(),
        "ScopeBuilder::finish must reject purged successor colliding with live head in another component"
    );
}
