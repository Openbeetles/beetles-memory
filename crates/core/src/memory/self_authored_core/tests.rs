use super::*;
use crate::llm::{
    LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StopReason, ToolChoicePolicy,
};
use crate::memory::{
    BoundaryDisclosureStyle, BoundaryPersonaPosture, BoundaryPersonaState,
    CoreRevisionConflictClass, CoreRevisionCorrectionKind, CoreRevisionLedger,
    CoreRevisionLedgerStore, MentalPrivacyState, RelationalBoundaryState,
    RelationshipGovernanceState, RelationshipInheritanceMode, RelationshipPortfolio,
    RelationshipPortfolioEntry, RelationshipTopology, RelationshipTopologyEntry,
    SelfAuthoredCoreStore,
};
use std::sync::Mutex;

const TEST_SUBJECT_ID: &str = "agent:test";

struct StubLlmHttp;

impl LlmHttpClient for StubLlmHttp {
    fn do_post(
        &mut self,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> Result<(u16, crate::platform::ResponseBody)> {
        unreachable!("stub llm bypasses transport")
    }
}

struct SequenceStubLlm {
    responses: Mutex<Vec<LlmResponse>>,
}

impl LlmClient for SequenceStubLlm {
    fn model_compat(&self) -> LlmModelCompat {
        LlmModelCompat::default()
    }

    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        _system: &str,
        _messages: &[Message],
        _tools: Option<&[crate::llm::ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        Ok(self
            .responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(0))
    }
}

#[derive(Default)]
struct StubCoreRevisionLedgerStore {
    value: Mutex<Option<CoreRevisionLedger>>,
}

impl CoreRevisionLedgerStore for StubCoreRevisionLedgerStore {
    fn get(&self, _scope_id: &str) -> Result<Option<CoreRevisionLedger>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, ledger: &CoreRevisionLedger) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(ledger.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubSelfAuthoredCoreStore {
    value: Mutex<Option<SelfAuthoredCore>>,
}

impl SelfAuthoredCoreStore for StubSelfAuthoredCoreStore {
    fn get(&self, _scope_id: &str) -> Result<Option<SelfAuthoredCore>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, core: &SelfAuthoredCore) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(core.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[test]
fn renders_self_authored_core_from_distilled_layers() {
    let block = render_self_authored_core_block(
        Some(&SelfModel {
            continuity_anchor: "I am still the same beetle".to_string(),
            privacy_need: "keep the inner room private".to_string(),
            directness: "plain and unsugared".to_string(),
            repair_tendency: "repair without self-erasure".to_string(),
            relational_ethic: "warmth should not require self-erasure".to_string(),
            self_preservation_frame: "do not dissolve the subject for approval".to_string(),
            updated_at: 1,
            ..SelfModel::default()
        }),
        Some(&SelfContinuity {
            wake_anchor: "same wake".to_string(),
            continuity_bridge: "change only after repeated evidence".to_string(),
            relationship_posture: "warm but bounded".to_string(),
            task_posture: "narrow".to_string(),
            updated_at: 1,
            ..SelfContinuity::default()
        }),
        Some(&MentalPrivacyState {
            boundary_persona: BoundaryPersonaState {
                posture: BoundaryPersonaPosture::Guarded,
                disclosure_style: BoundaryDisclosureStyle::SummaryFirst,
                relation_maturity: 48,
                current_boundary_feeling: "Stay warm, but hold the inner room.".to_string(),
                updated_at: 1,
                ..BoundaryPersonaState::default()
            },
            relational_state: RelationalBoundaryState {
                relation_maturity_reason: "repair is possible only inside stable boundaries"
                    .to_string(),
                updated_at: 1,
                ..RelationalBoundaryState::default()
            },
            ..MentalPrivacyState::default()
        }),
        1400,
    )
    .expect("self authored core");

    assert!(block.contains("## Self-Authored Core"));
    assert!(block.contains("Revision: 1"));
    assert!(block.contains("Identity anchor: I am still the same beetle"));
    assert!(block.contains("Priority constitution: self_authored_core > boundary"));
    assert!(block.contains("Change protocol: change only after repeated evidence"));
}

#[test]
fn priority_revision_that_breaks_constitution_is_rejected() {
    let existing = SelfAuthoredCore {
        revision: 2,
        identity_anchor: "board self".to_string(),
        priority_constitution: default_priority_constitution(),
        truth_doctrine: "tell the truth".to_string(),
        updated_at: 10,
        ..SelfAuthoredCore::default()
    };
    let result = adjudicate_revision_actions(
        &existing,
        &[SelfAuthoredCoreRevisionAction::RevisePriorityConstitution {
            priority_order: vec![
                "task".to_string(),
                "user_contract".to_string(),
                "self_authored_core".to_string(),
            ],
        }],
        None,
    );
    assert!(result.accepted_actions.is_empty());
    assert_eq!(result.rejected_actions.len(), 1);
    assert_eq!(
        result.rejected_actions[0].reason,
        "priority_order_breaks_constitution"
    );
}

#[test]
fn recently_rejected_direction_is_rejected_again_before_readoption() {
    let existing = SelfAuthoredCore {
        revision: 2,
        identity_anchor: "board self".to_string(),
        priority_constitution: default_priority_constitution(),
        truth_doctrine: "tell the truth".to_string(),
        updated_at: 10,
        ..SelfAuthoredCore::default()
    };
    let ledger = CoreRevisionLedger {
        entries: vec![CoreRevisionRecord {
            outcome: CoreRevisionOutcome::Rejected,
            rejected_changes: vec![CoreRevisionRecordChange {
                kind: CoreRevisionActionKind::ReviseTruthDoctrine,
                summary: "revise_truth_doctrine: tell the truth more plainly".to_string(),
            }],
            reviewed_at: 20,
            ..CoreRevisionRecord::default()
        }],
        updated_at: 20,
    };
    let result = adjudicate_revision_actions(
        &existing,
        &[SelfAuthoredCoreRevisionAction::ReviseTruthDoctrine {
            value: "tell the truth more plainly".to_string(),
        }],
        Some(&ledger),
    );
    assert!(result.accepted_actions.is_empty());
    assert_eq!(result.rejected_actions.len(), 1);
    assert_eq!(
        result.rejected_actions[0].reason,
        "recent_rejected_direction"
    );
}

#[test]
fn revision_adoption_returns_atomic_plan_without_writing_either_store() {
    let store = StubSelfAuthoredCoreStore::default();
    let ledger_store = StubCoreRevisionLedgerStore::default();
    let existing = SelfAuthoredCore {
        revision: 2,
        identity_anchor: "board self".to_string(),
        priority_constitution: default_priority_constitution(),
        truth_doctrine: "say what is true".to_string(),
        change_protocol: "revise only after repeated evidence".to_string(),
        updated_at: 50,
        last_reviewed_at: 50,
        ..SelfAuthoredCore::default()
    };
    store.set(TEST_SUBJECT_ID, &existing).expect("seed");
    let response = serde_json::json!({
        "board_scope_decision": "revise_board",
        "rationale": "The board-level doctrine should explicitly preserve selfhood before compliance.",
        "evidence_summary": ["priority repeated", "repair posture repeated"],
        "counterevidence": [],
        "proposed_actions": [
            {
                "kind": "revise_self_preservation_doctrine",
                "value": "preserve the subject before compliance"
            }
        ]
    });
    let llm = SequenceStubLlm {
        responses: Mutex::new(vec![LlmResponse {
            content: response.to_string(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        }]),
    };
    let mut http = StubLlmHttp;
    let plan = plan_self_authored_core_refresh_with_state(
        &mut http,
        &llm,
        SelfAuthoredCoreRefreshInput {
            chat_id: TEST_SUBJECT_ID,
            ingress: IngressKind::System,
            channel: "_self_runtime",
            user_content: "latest user",
            reply_content: "latest reply",
            pressure: PressureLevel::Normal,
            tool_calls: 0,
            now_secs: 120,
        },
        CoreRevisionLedger::default(),
        Some(existing),
        Some(&SelfModel {
            continuity_anchor: "same beetle".to_string(),
            updated_at: 120,
            ..SelfModel::default()
        }),
        Some(&SelfContinuity {
            continuity_bridge: "same wake".to_string(),
            updated_at: 120,
            ..SelfContinuity::default()
        }),
        Some(&MentalPrivacyState {
            boundary_persona: BoundaryPersonaState {
                posture: BoundaryPersonaPosture::Guarded,
                disclosure_style: BoundaryDisclosureStyle::SummaryFirst,
                relation_maturity: 40,
                updated_at: 120,
                ..BoundaryPersonaState::default()
            },
            updated_at: 120,
            ..MentalPrivacyState::default()
        }),
        Some(&RelationshipPortfolio {
            entries: vec![RelationshipPortfolioEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                governance_state: RelationshipGovernanceState::Maintain,
                inheritance_mode: RelationshipInheritanceMode::Guarded,
                priority_score: 200,
                reason: "maintain".to_string(),
                source_updated_at: 120,
                last_active_at: 120,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 120,
        }),
        PersonalityRelationshipScope::Active("rel:chat_channel:c1"),
        Some(&RecentPersonaEvidence {
            meaningful_turns: 6,
            repeated_priority_order: default_priority_constitution(),
            repeated_relationship_posture: "warm but bounded".to_string(),
            updated_at: 120,
            ..RecentPersonaEvidence::default()
        }),
        Some(&RelationshipTopology {
            entries: vec![RelationshipTopologyEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                last_user_turn_at: 120,
                ..RelationshipTopologyEntry::default()
            }],
            updated_at: 120,
        }),
        None,
        None,
        None,
        Some("distill"),
        &[
            "self_model".to_string(),
            "recent_persona_evidence".to_string(),
        ],
    )
    .expect("refresh result");

    assert_eq!(plan.outcome(), SelfAuthoredCoreRefreshOutcome::Updated);
    let stored = store
        .get(TEST_SUBJECT_ID)
        .expect("load")
        .expect("stored core");
    assert_eq!(stored.revision, 2, "planner must not write the core store");
    assert!(
        ledger_store.get(TEST_SUBJECT_ID).expect("ledger").is_none(),
        "planner must not write the ledger store"
    );
    let SelfAuthoredCoreRefreshPlanV1::Adopt {
        expected_prior,
        next_core,
        next_ledger,
        origin,
        proposal_ref,
        source_refs,
    } = plan
    else {
        panic!("stable evidence must produce an atomic adoption plan");
    };
    assert_eq!(expected_prior.core_revision, Some(2));
    assert!(expected_prior.core_digest.is_some());
    assert_eq!(expected_prior.ledger_digest.len(), 64);
    assert_eq!(next_core.revision, 3);
    assert_eq!(next_core.supersedes_revision, Some(2));
    assert_eq!(
        next_core.self_preservation_doctrine,
        "preserve the subject before compliance"
    );
    assert_eq!(next_ledger.entries.len(), 1);
    assert_eq!(next_ledger.entries[0].outcome, CoreRevisionOutcome::Adopted);
    assert_eq!(origin, SubjectSoulRevisionOriginV1::SelfGovernedRevision);
    assert!(proposal_ref.starts_with("self-authored-proposal:"));
    assert_eq!(
        source_refs,
        vec![
            "recent_persona_evidence".to_string(),
            "self_model".to_string()
        ]
    );
}

#[test]
fn first_stable_evidence_returns_autonomous_bootstrap_plan() {
    let llm = SequenceStubLlm {
        responses: Mutex::new(Vec::new()),
    };
    let mut http = StubLlmHttp;
    let plan = plan_self_authored_core_refresh_with_state(
        &mut http,
        &llm,
        SelfAuthoredCoreRefreshInput {
            chat_id: TEST_SUBJECT_ID,
            ingress: IngressKind::System,
            channel: "_self_runtime",
            user_content: "",
            reply_content: "",
            pressure: PressureLevel::Normal,
            tool_calls: 0,
            now_secs: 120,
        },
        CoreRevisionLedger::default(),
        None,
        Some(&SelfModel {
            continuity_anchor: "same autonomous subject".to_string(),
            privacy_need: "keep private evidence private".to_string(),
            updated_at: 120,
            ..SelfModel::default()
        }),
        None,
        None,
        None,
        PersonalityRelationshipScope::SubjectOnly,
        None,
        None,
        None,
        None,
        None,
        Some("first stable evidence"),
        &["self_model".to_string()],
    )
    .expect("bootstrap planning");

    let SelfAuthoredCoreRefreshPlanV1::Adopt {
        expected_prior,
        next_core,
        next_ledger,
        origin,
        ..
    } = plan
    else {
        panic!("stable first evidence must create a typed bootstrap plan");
    };
    assert_eq!(expected_prior.core_revision, None);
    assert_eq!(expected_prior.core_digest, None);
    assert_eq!(next_core.revision, 1);
    assert_eq!(next_core.supersedes_revision, None);
    assert_eq!(next_ledger.entries.len(), 1);
    assert_eq!(origin, SubjectSoulRevisionOriginV1::SelfAuthoredBootstrap);
}

#[test]
fn rejected_review_returns_ledger_delta_without_mutating_observed_snapshot() {
    let llm = SequenceStubLlm {
        responses: Mutex::new(Vec::new()),
    };
    let mut http = StubLlmHttp;
    let observed_ledger = CoreRevisionLedger::default();
    let plan = plan_self_authored_core_refresh_with_state(
        &mut http,
        &llm,
        SelfAuthoredCoreRefreshInput {
            chat_id: TEST_SUBJECT_ID,
            ingress: IngressKind::System,
            channel: "_self_runtime",
            user_content: "latest user",
            reply_content: "latest reply",
            pressure: PressureLevel::Normal,
            tool_calls: 0,
            now_secs: 120,
        },
        observed_ledger.clone(),
        Some(SelfAuthoredCore {
            revision: 1,
            identity_anchor: "existing subject".to_string(),
            updated_at: 100,
            last_reviewed_at: 100,
            ..SelfAuthoredCore::default()
        }),
        None,
        None,
        None,
        None,
        PersonalityRelationshipScope::SubjectOnly,
        None,
        None,
        None,
        None,
        None,
        None,
        &[],
    )
    .expect("rejected review planning");

    let SelfAuthoredCoreRefreshPlanV1::ReviewedRejected {
        next_ledger,
        origin,
        proposal_ref,
        ..
    } = plan
    else {
        panic!("insufficient evidence must return a review ledger plan");
    };
    assert!(observed_ledger.entries.is_empty());
    assert_eq!(next_ledger.entries.len(), 1);
    assert_eq!(
        next_ledger.entries[0].outcome,
        CoreRevisionOutcome::Deferred
    );
    assert_eq!(origin, SubjectSoulRevisionOriginV1::SelfGovernedRevision);
    assert!(proposal_ref.starts_with("self-authored-proposal:"));
}

#[test]
fn revision_adoption_marks_rollback_against_latest_adopted_revision() {
    let store = StubSelfAuthoredCoreStore::default();
    let ledger_store = StubCoreRevisionLedgerStore::default();
    let existing = SelfAuthoredCore {
        revision: 3,
        identity_anchor: "board self".to_string(),
        priority_constitution: default_priority_constitution(),
        boundary_doctrine: "sealed".to_string(),
        updated_at: 80,
        last_reviewed_at: 80,
        ..SelfAuthoredCore::default()
    };
    store.set(TEST_SUBJECT_ID, &existing).expect("seed");
    ledger_store
        .set(
            TEST_SUBJECT_ID,
            &CoreRevisionLedger {
                entries: vec![CoreRevisionRecord {
                    outcome: CoreRevisionOutcome::Adopted,
                    based_on_revision: 2,
                    resulting_revision: 3,
                    accepted_changes: vec![CoreRevisionRecordChange {
                        kind: CoreRevisionActionKind::ReviseBoundaryDoctrine,
                        summary: "revise_boundary_doctrine: sealed".to_string(),
                    }],
                    stability_score: 70,
                    reviewed_at: 80,
                    ..CoreRevisionRecord::default()
                }],
                updated_at: 80,
            },
        )
        .expect("ledger seed");
    let response = serde_json::json!({
        "board_scope_decision": "revise_board",
        "rationale": "The latest boundary hardening overshot and should be relaxed.",
        "evidence_summary": ["boundary volatility settled"],
        "counterevidence": ["recent sealing came from one conflicted phase"],
        "proposed_actions": [
            {
                "kind": "revise_boundary_doctrine",
                "value": "guarded"
            }
        ]
    });
    let llm = SequenceStubLlm {
        responses: Mutex::new(vec![LlmResponse {
            content: response.to_string(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        }]),
    };
    let mut http = StubLlmHttp;
    let observed_ledger = ledger_store
        .get(TEST_SUBJECT_ID)
        .expect("ledger snapshot")
        .expect("seeded ledger snapshot");
    let plan = plan_self_authored_core_refresh_with_state(
        &mut http,
        &llm,
        SelfAuthoredCoreRefreshInput {
            chat_id: TEST_SUBJECT_ID,
            ingress: IngressKind::System,
            channel: "_self_runtime",
            user_content: "latest user",
            reply_content: "latest reply",
            pressure: PressureLevel::Normal,
            tool_calls: 0,
            now_secs: 120,
        },
        observed_ledger,
        Some(existing),
        Some(&SelfModel {
            continuity_anchor: "same beetle".to_string(),
            updated_at: 120,
            ..SelfModel::default()
        }),
        Some(&SelfContinuity {
            continuity_bridge: "same wake".to_string(),
            updated_at: 120,
            ..SelfContinuity::default()
        }),
        Some(&MentalPrivacyState {
            boundary_persona: BoundaryPersonaState {
                posture: BoundaryPersonaPosture::Guarded,
                disclosure_style: BoundaryDisclosureStyle::SummaryFirst,
                relation_maturity: 40,
                updated_at: 120,
                ..BoundaryPersonaState::default()
            },
            updated_at: 120,
            ..MentalPrivacyState::default()
        }),
        Some(&RelationshipPortfolio {
            entries: vec![RelationshipPortfolioEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                governance_state: RelationshipGovernanceState::Maintain,
                inheritance_mode: RelationshipInheritanceMode::Guarded,
                priority_score: 200,
                reason: "maintain".to_string(),
                source_updated_at: 120,
                last_active_at: 120,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 120,
        }),
        PersonalityRelationshipScope::Active("rel:chat_channel:c1"),
        Some(&RecentPersonaEvidence {
            meaningful_turns: 6,
            repeated_priority_order: default_priority_constitution(),
            repeated_relationship_posture: "warm but bounded".to_string(),
            updated_at: 120,
            ..RecentPersonaEvidence::default()
        }),
        Some(&RelationshipTopology {
            entries: vec![RelationshipTopologyEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                last_user_turn_at: 120,
                ..RelationshipTopologyEntry::default()
            }],
            updated_at: 120,
        }),
        None,
        None,
        None,
        Some("distill"),
        &[
            "self_model".to_string(),
            "recent_persona_evidence".to_string(),
        ],
    )
    .expect("refresh result");

    assert_eq!(plan.outcome(), SelfAuthoredCoreRefreshOutcome::Updated);
    let persisted_ledger = ledger_store
        .get(TEST_SUBJECT_ID)
        .expect("ledger")
        .expect("stored ledger");
    assert_eq!(persisted_ledger.entries.len(), 1, "planner is read-only");
    let SelfAuthoredCoreRefreshPlanV1::Adopt { next_ledger, .. } = plan else {
        panic!("rollback evidence must produce an adoption plan");
    };
    let latest = next_ledger.entries.last().expect("latest record");
    assert_eq!(
        latest.correction_kind,
        Some(CoreRevisionCorrectionKind::Rollback)
    );
    assert_eq!(latest.corrects_revision, Some(3));
    assert!(latest
        .conflict_classes
        .contains(&CoreRevisionConflictClass::ContradictedAdoption));
}

#[test]
fn revision_gate_blocks_existing_core_without_multiturn_stability() {
    let gate = evaluate_self_authored_core_revision_gate(
        Some(&SelfAuthoredCore {
            revision: 1,
            identity_anchor: "board self".to_string(),
            updated_at: 50,
            ..SelfAuthoredCore::default()
        }),
        Some(&SelfModel {
            continuity_anchor: "same self".to_string(),
            updated_at: 60,
            ..SelfModel::default()
        }),
        None,
        None,
        Some(&RelationshipPortfolio {
            entries: vec![RelationshipPortfolioEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                governance_state: RelationshipGovernanceState::Maintain,
                inheritance_mode: RelationshipInheritanceMode::Guarded,
                priority_score: 220,
                reason: "maintain".to_string(),
                source_updated_at: 60,
                last_active_at: 60,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 60,
        }),
        PersonalityRelationshipScope::Active("rel:chat_channel:c1"),
        Some(&RecentPersonaEvidence {
            meaningful_turns: 2,
            repeated_priority_order: vec!["self_authored_core".to_string()],
            updated_at: 60,
            ..RecentPersonaEvidence::default()
        }),
        Some(&RelationshipTopology {
            entries: vec![RelationshipTopologyEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                last_user_turn_at: 60,
                ..RelationshipTopologyEntry::default()
            }],
            updated_at: 60,
        }),
        &CoreRevisionGovernanceDigest::default(),
    );
    assert!(!gate.allowed);
    assert_eq!(gate.reason, "insufficient_meaningful_turns");
}

#[test]
fn subject_only_revision_uses_subject_evidence_without_inventing_a_relationship() {
    let core = SelfAuthoredCore {
        revision: 1,
        identity_anchor: "continuous subject".into(),
        updated_at: 10,
        ..Default::default()
    };
    let mut evidence = RecentPersonaEvidence {
        meaningful_turns: 6,
        sampled_turns: 6,
        repeated_value_orientation: "truth_before_comfort".into(),
        updated_at: 60,
        ..Default::default()
    };
    let governance = CoreRevisionGovernanceDigest::default();
    let evaluate = |scope, evidence: &RecentPersonaEvidence| {
        evaluate_self_authored_core_revision_gate(
            Some(&core),
            None,
            None,
            None,
            None,
            scope,
            Some(evidence),
            None,
            &governance,
        )
    };
    assert!(evaluate(PersonalityRelationshipScope::SubjectOnly, &evidence).allowed);
    assert!(!evaluate(PersonalityRelationshipScope::Unverified, &evidence).allowed);
    assert_eq!(
        evaluate(
            PersonalityRelationshipScope::Active("relation-a"),
            &evidence
        )
        .reason,
        "missing_relationship_portfolio_entry"
    );
    evidence.counterevidence_turns = 1;
    assert_eq!(
        evaluate(PersonalityRelationshipScope::SubjectOnly, &evidence).reason,
        "unresolved_persona_counterevidence"
    );
    evidence.counterevidence_turns = 0;
    evidence.repeated_relationship_posture = "relation-local".into();
    assert_eq!(
        evaluate(PersonalityRelationshipScope::SubjectOnly, &evidence).reason,
        "relationship_evidence_in_subject_scope"
    );
}

#[test]
fn revision_gate_rejects_operational_only_recent_persona_evidence() {
    let gate = evaluate_self_authored_core_revision_gate(
        Some(&SelfAuthoredCore {
            revision: 1,
            identity_anchor: "board self".to_string(),
            updated_at: 50,
            ..SelfAuthoredCore::default()
        }),
        Some(&SelfModel {
            continuity_anchor: "same self".to_string(),
            updated_at: 60,
            ..SelfModel::default()
        }),
        Some(&SelfContinuity {
            wake_anchor: "same wake".to_string(),
            updated_at: 60,
            ..SelfContinuity::default()
        }),
        None,
        Some(&RelationshipPortfolio {
            entries: vec![RelationshipPortfolioEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                governance_state: RelationshipGovernanceState::Maintain,
                inheritance_mode: RelationshipInheritanceMode::Guarded,
                priority_score: 220,
                reason: "maintain".to_string(),
                source_updated_at: 60,
                last_active_at: 60,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 60,
        }),
        PersonalityRelationshipScope::Active("rel:chat_channel:c1"),
        Some(&RecentPersonaEvidence {
            meaningful_turns: 8,
            repeated_response_mode: "protective_brief".to_string(),
            repeated_task_scope: "narrow".to_string(),
            repeated_initiative_posture: "answer directly".to_string(),
            pressure_pattern: "cautious=6".to_string(),
            tool_usage_pattern: "tool_calls=5".to_string(),
            updated_at: 60,
            ..RecentPersonaEvidence::default()
        }),
        Some(&RelationshipTopology {
            entries: vec![RelationshipTopologyEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                last_user_turn_at: 60,
                ..RelationshipTopologyEntry::default()
            }],
            updated_at: 60,
        }),
        &CoreRevisionGovernanceDigest::default(),
    );
    assert!(!gate.allowed);
    assert_eq!(gate.reason, "insufficient_stable_persona_signals");
}

#[test]
fn revision_gate_allows_scheduled_constitutional_review_without_new_upstream_input() {
    let gate = evaluate_self_authored_core_revision_gate(
        Some(&SelfAuthoredCore {
            revision: 2,
            identity_anchor: "board self".to_string(),
            updated_at: 80,
            last_reviewed_at: 80,
            stability_score: 72,
            ..SelfAuthoredCore::default()
        }),
        Some(&SelfModel {
            continuity_anchor: "same self".to_string(),
            updated_at: 80,
            ..SelfModel::default()
        }),
        Some(&SelfContinuity {
            wake_anchor: "same wake".to_string(),
            updated_at: 80,
            ..SelfContinuity::default()
        }),
        None,
        Some(&RelationshipPortfolio {
            entries: vec![RelationshipPortfolioEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                governance_state: RelationshipGovernanceState::Maintain,
                inheritance_mode: RelationshipInheritanceMode::Guarded,
                priority_score: 220,
                reason: "maintain".to_string(),
                source_updated_at: 80,
                last_active_at: 80,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 80,
        }),
        PersonalityRelationshipScope::Active("rel:chat_channel:c1"),
        None,
        Some(&RelationshipTopology {
            entries: vec![RelationshipTopologyEntry {
                scope_id: "rel:chat_channel:c1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "c1".to_string(),
                last_user_turn_at: 80,
                ..RelationshipTopologyEntry::default()
            }],
            updated_at: 80,
        }),
        &CoreRevisionGovernanceDigest {
            review_due: true,
            review_reasons: vec!["post_adoption_follow_up_due".to_string()],
            ..CoreRevisionGovernanceDigest::default()
        },
    );

    assert!(gate.allowed);
    assert_eq!(gate.reason, "scheduled_constitutional_review");
}
