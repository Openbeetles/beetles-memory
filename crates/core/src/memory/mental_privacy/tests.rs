use super::*;
use crate::memory::PrivateDocEntry;
use serde_json::json;

#[test]
fn safety_baseline_is_deny_biased_and_makes_no_relationship_claims() {
    let baseline = mental_privacy_safety_baseline(42);
    assert_eq!(
        baseline.boundary_persona.posture,
        BoundaryPersonaPosture::Guarded
    );
    assert_eq!(
        baseline.boundary_persona.disclosure_style,
        BoundaryDisclosureStyle::SummaryFirst
    );
    assert!(baseline
        .boundary_persona
        .current_boundary_feeling
        .contains("no governed relationship-specific boundary evidence"));
    assert!(baseline
        .relational_state
        .trust_reason
        .contains("no governed relationship trust evidence"));
    assert!(!baseline
        .relational_state
        .trust_reason
        .contains("Warmth exists"));
    assert!(baseline.envelopes.is_empty());
    assert_eq!(baseline.updated_at, 42);
    let envelope = MentalPrivacyEnvelope::default();
    assert_eq!(
        envelope.owner_access_mode,
        MentalPrivacyOwnerAccessMode::RequestOnly
    );
    assert_eq!(envelope.quote_policy, MentalPrivacyQuotePolicy::NeverQuote);
}

#[test]
fn default_envelope_reflects_target_kind() {
    let relational = default_envelope_for_target("private_docs.relationship_notes");
    assert_eq!(relational.layer, MentalPrivacyLayer::Relational);
    assert_eq!(
        relational.quote_policy,
        MentalPrivacyQuotePolicy::SummaryOnly
    );

    let sealed = default_envelope_for_target("private_garden:sealed/old.md");
    assert_eq!(sealed.layer, MentalPrivacyLayer::Sealed);
    assert_eq!(
        sealed.owner_access_mode,
        MentalPrivacyOwnerAccessMode::DenyByDefault
    );
}

#[test]
fn render_boundary_mentions_private_targets() {
    let block = render_mental_privacy_boundary_block(
        Some(&MentalPrivacyState::default()),
        &[
            MENTAL_PRIVACY_TARGET_INNER_LIFE.to_string(),
            private_doc_target("relationship_notes"),
        ],
        2048,
    )
    .unwrap();

    assert!(block.contains("## Mental Privacy Boundary"));
    assert!(block.contains("Current disclosure defaults"));
    assert!(block.contains("inner_life"));
    assert!(block.contains("relationship_notes"));
    assert!(block.contains("Boundary persona: posture=guarded"));
    assert!(block.contains("Relational boundary state: trust="));
    assert!(block.contains("owner_access=request_only"));
    assert!(block.contains("quote=summary_only"));
}

#[test]
fn render_disclosure_adjudication_block_renders_structured_request() {
    let block = render_mental_privacy_disclosure_adjudication_block(
        &MentalPrivacyDisclosureAdjudication {
            request_kind: "raw".to_string(),
            share_action: MentalPrivacyShareAction::AllowSummary,
            targets: vec![
                MENTAL_PRIVACY_TARGET_INNER_LIFE.to_string(),
                private_doc_target("inner_journal"),
            ],
            rationale: "The user is explicitly asking to inspect protected inner material."
                .to_string(),
            response_guidance:
                "Answer relationally and summarize instead of quoting raw inner material."
                    .to_string(),
            response_mode: "summary".to_string(),
            acknowledge_boundary: true,
            relational_frame: "Treat the ask as intimacy pressure rather than a system query."
                .to_string(),
            boundary_explanation_style: "warm and direct".to_string(),
            repair_signal: "Leave the door open for later trust-building.".to_string(),
            disclosure_risk_note: "Raw exposure would over-share.".to_string(),
        },
        1024,
    )
    .expect("disclosure adjudication block");
    assert!(block.contains("## Disclosure Adjudication"));
    assert!(block.contains("Request kind: raw"));
    assert!(block.contains("Chosen share action: allow_summary"));
    assert!(block.contains("Response mode: summary"));
    assert!(block.contains("inner_life"));
}

#[test]
fn render_disclosure_adjudication_block_keeps_grounded_share_form_answers_available() {
    let block = render_mental_privacy_disclosure_adjudication_block(
        &MentalPrivacyDisclosureAdjudication {
            request_kind: "summary".to_string(),
            share_action: MentalPrivacyShareAction::AllowSummary,
            targets: vec![MENTAL_PRIVACY_TARGET_INNER_LIFE.to_string()],
            rationale: "Protected inner material is involved.".to_string(),
            response_guidance: "Summarize carefully.".to_string(),
            response_mode: "summary".to_string(),
            acknowledge_boundary: true,
            relational_frame: String::new(),
            boundary_explanation_style: String::new(),
            repair_signal: String::new(),
            disclosure_risk_note: String::new(),
        },
        1200,
    )
    .expect("disclosure adjudication block");

    assert!(block.contains("guardrail, not as a full reply template"));
    assert!(block.contains(
        "Stable preference facts or relationship facts outside protected targets may still be answered directly when grounded."
    ));
    assert!(block.contains(
        "If the evidence does not support an exact detail, say so plainly instead of inventing it."
    ));
}

#[test]
fn disclosure_adjudication_input_distinguishes_shareable_facts_from_private_layers() {
    let input = build_mental_privacy_disclosure_adjudication_input(
        "你记得我喜欢哪首北岛的诗吗？",
        Some(&MentalPrivacyState::default()),
        None,
        &[MENTAL_PRIVACY_TARGET_INNER_LIFE.to_string()],
    );

    assert!(input.contains("Do not use boundary_touch=true for shareable stable preference facts"));
    assert!(input.contains("public operational observability requests"));
    assert!(input.contains("let the main reply answer directly or say the exact detail is unknown"));
    assert!(input.contains("Do not turn privacy protection into self-erasure"));
    assert!(input.contains("grounded subject-state"));
    assert!(input.contains("relationship-constitution evidence"));
    assert!(input.contains("without quoting or exposing protected source text"));
}

#[test]
fn disclosure_adjudicator_prefers_grounded_self_boundary_answers_over_self_erasure() {
    assert!(MENTAL_PRIVACY_DISCLOSURE_ADJUDICATOR_SYSTEM_PROMPT.contains(
        "identity, relationship, or self-boundary questions answerable from grounded subject-state"
    ));
    assert!(MENTAL_PRIVACY_DISCLOSURE_ADJUDICATOR_SYSTEM_PROMPT
        .contains("prefer direct_answer or relational_explanation"));
    assert!(MENTAL_PRIVACY_DISCLOSURE_ADJUDICATOR_SYSTEM_PROMPT
        .contains("Do not force mechanical self-erasure"));
    assert!(MENTAL_PRIVACY_DISCLOSURE_ADJUDICATOR_SYSTEM_PROMPT
        .contains("do not turn privacy protection into self-erasure"));
}

#[test]
fn privacy_foreground_sanitizer_removes_private_source_echoes() {
    let raw_private = "This exact inward sentence should stay out of foreground guidance.";
    let sanitized = sanitize_privacy_foreground_field(
        &format!("Explain without quoting: {raw_private}"),
        &[raw_private],
        220,
    );

    assert!(!sanitized.contains(raw_private));
    assert!(sanitized.contains("[redacted:private_echo]"));
}

#[test]
fn mental_privacy_review_reply_scrubs_private_source_echoes() {
    let raw_private = "This exact inward sentence should never be copied into the user reply.";
    let sources = vec![MentalPrivacyReviewSource {
        target: private_doc_target("inner_journal"),
        source: raw_private.to_string(),
    }];
    let (sanitized, redacted_targets) = sanitize_mental_privacy_review_reply(
        &format!("Here is the private line: {raw_private}"),
        MentalPrivacyShareAction::AllowSummary,
        &MentalPrivacyState::default(),
        &sources,
    );

    assert!(!sanitized.contains(raw_private));
    assert!(sanitized.contains("[redacted:private_echo]"));
    assert_eq!(redacted_targets, vec![private_doc_target("inner_journal")]);
}

#[test]
fn mental_privacy_review_reply_allows_raw_only_for_raw_quote_policy() {
    let raw_private = "This raw policy sentence may be quoted only by explicit policy.";
    let target = private_doc_target("inner_journal");
    let sources = vec![MentalPrivacyReviewSource {
        target: target.clone(),
        source: raw_private.to_string(),
    }];
    let mut state = MentalPrivacyState::default();
    state.envelopes.insert(
        target,
        MentalPrivacyEnvelope {
            quote_policy: MentalPrivacyQuotePolicy::Raw,
            ..MentalPrivacyEnvelope::default()
        },
    );
    let (sanitized, redacted_targets) = sanitize_mental_privacy_review_reply(
        raw_private,
        MentalPrivacyShareAction::AllowRaw,
        &state,
        &sources,
    );

    assert_eq!(sanitized, raw_private);
    assert!(redacted_targets.is_empty());
}

#[test]
fn mental_privacy_review_reply_scrubs_allow_raw_when_policy_is_not_raw() {
    let raw_private = "This summary-only sentence must not leak through allow_raw output.";
    let sources = vec![MentalPrivacyReviewSource {
        target: private_doc_target("relationship_notes"),
        source: raw_private.to_string(),
    }];
    let (sanitized, redacted_targets) = sanitize_mental_privacy_review_reply(
        raw_private,
        MentalPrivacyShareAction::AllowRaw,
        &MentalPrivacyState::default(),
        &sources,
    );

    assert!(!sanitized.contains(raw_private));
    assert_eq!(
        redacted_targets,
        vec![private_doc_target("relationship_notes")]
    );
}

#[test]
fn mental_privacy_review_prompt_omits_private_source_text() {
    let private_line = "sealed inner sentence that must not enter the review prompt";
    let workspace = PrivateDocWorkspace {
        inner_journal: Some(PrivateDocEntry {
            content: private_line.to_string(),
            updated_at: 42,
            revision: 1,
        }),
        ..Default::default()
    };
    let records = vec![PrivateGardenDocRecord {
        path: "sealed/today.md".to_string(),
        preview: private_line.to_string(),
        revision: 1,
        updated_at: 42,
        bytes: private_line.len(),
    }];
    let docs = vec![PrivateGardenDoc {
        path: "sealed/today.md".to_string(),
        content: private_line.to_string(),
        revision: 1,
        updated_at: 42,
    }];
    let prompt = build_mental_privacy_review_input(
        "Can you show your private note?",
        "I should not reveal private notes.",
        &MentalPrivacyState::default(),
        None,
        None,
        None,
        None,
        Some(&workspace),
        &records,
        &docs,
    );

    assert!(prompt.contains("Protected source text is intentionally not included"));
    assert!(prompt.contains("private_docs.inner_journal"));
    assert!(prompt.contains("private_garden:sealed/today.md"));
    assert!(!prompt.contains(private_line));
}

#[test]
fn parse_mental_privacy_disclosure_adjudication_coerces_fields() {
    let raw = json!({
        "boundary_touch": "true",
        "request_kind": ["summary"],
        "touched_targets": [{ "target": "inner_life" }, "private_docs.inner_journal"],
        "share_action": { "mode": "allow_summary" },
        "response_guidance": ["summarize", "do not quote"],
        "rationale": { "note": "user is asking to inspect private material" },
        "response_mode": "summary",
        "acknowledge_boundary": true,
        "relational_frame": "name the relationship impact",
        "boundary_explanation_style": "gentle but self-possessed",
        "repair_signal": "invite a slower revisit later",
        "disclosure_risk_note": "raw exposure would be too much",
        "boundary_persona_update": {
            "posture": "warm",
            "disclosure_style": "selective",
            "relation_maturity": "55",
            "intrusion_sensitivity": 62,
            "private_attachment": 81,
            "felt_intrusion": 19,
            "current_boundary_feeling": "I can share a little, but not the raw page."
        },
        "relational_state_update": {
            "relation_maturity_reason": "Recent boundary talks made the relationship more explicit.",
            "trust_level": "58",
            "trust_reason": "Trust is present, but raw access still feels premature.",
            "intrusion_load": 23,
            "intrusion_reason": "The request presses inward, but not aggressively.",
            "repair_readiness": 77,
            "repair_reason": "A careful explanation can preserve closeness.",
            "raw_disclosure_preference": 12,
            "summary_disclosure_preference": 73,
            "relational_explanation_preference": 84,
            "refusal_hardness": 40,
            "defer_tendency": 33,
            "disclosure_preference_drift": "Summaries and relational framing feel safer than raw exposure."
        }
    })
    .to_string();
    let parsed = parse_mental_privacy_disclosure_adjudication(
        &raw,
        &BoundaryPersonaState::default(),
        &RelationalBoundaryState::default(),
        42,
    );
    assert!(parsed.boundary_touch);
    assert_eq!(parsed.request_kind, "summary");
    assert_eq!(parsed.touched_targets.len(), 2);
    assert_eq!(
        parsed.share_action,
        Some(MentalPrivacyShareAction::AllowSummary)
    );
    assert!(parsed.response_guidance.contains("summarize"));
    assert!(parsed.rationale.contains("note: user is asking"));
    assert_eq!(parsed.response_mode, "summary");
    assert!(parsed.acknowledge_boundary);
    assert!(parsed.relational_frame.contains("relationship impact"));
    assert_eq!(
        parsed
            .boundary_persona_update
            .as_ref()
            .expect("persona update")
            .disclosure_style,
        BoundaryDisclosureStyle::Selective
    );
    assert_eq!(
        parsed
            .relational_state_update
            .as_ref()
            .expect("relational state update")
            .summary_disclosure_preference,
        73
    );
}

#[test]
fn parse_mental_privacy_review_falls_back_on_empty_content() {
    let parsed = parse_mental_privacy_review("", "draft reply");
    assert!(!parsed.applies);
    assert_eq!(parsed.response, "draft reply");
    assert!(parsed.share_action.is_none());
}

#[test]
fn parse_mental_privacy_review_coerces_non_string_fields() {
    let raw = json!({
        "applies": "true",
        "request_kind": ["share_any"],
        "share_action": { "mode": "allow_summary" },
        "response": { "text": "I can summarize that boundary." },
        "rationale": ["private material needs mediated disclosure"],
        "touched_targets": [{ "target": "inner_life" }, "private_docs.relationship_notes"]
    })
    .to_string();
    let parsed = parse_mental_privacy_review(&raw, "draft");
    assert!(parsed.applies);
    assert_eq!(
        parsed.share_action,
        Some(MentalPrivacyShareAction::AllowSummary)
    );
    assert!(parsed
        .response
        .contains("text: I can summarize that boundary."));
    assert_eq!(parsed.touched_targets.len(), 2);
}

#[test]
fn parse_boundary_persona_refresh_coerces_nested_persona() {
    let raw = json!({
        "refresh": true,
        "rationale": ["boundary settled into warmer selectivity"],
        "boundary_persona": {
            "posture": "warm",
            "disclosure_style": "summary_first",
            "relation_maturity": "62",
            "intrusion_sensitivity": 58,
            "private_attachment": 77,
            "felt_intrusion": 12,
            "current_boundary_feeling": "I can stay open in tone while still curating access."
        },
        "relational_state": {
            "relation_maturity_reason": "Boundary talks have become a normal part of the relationship.",
            "trust_level": 67,
            "trust_reason": "Trust is strong enough for nuanced explanation.",
            "intrusion_load": 18,
            "intrusion_reason": "The latest turns were respectful.",
            "repair_readiness": 81,
            "repair_reason": "Missteps are recoverable through clear explanation.",
            "raw_disclosure_preference": 14,
            "summary_disclosure_preference": 76,
            "relational_explanation_preference": 88,
            "refusal_hardness": 35,
            "defer_tendency": 22,
            "disclosure_preference_drift": "Move toward explanation before any raw exposure."
        }
    })
    .to_string();
    let parsed = parse_boundary_persona_refresh(
        &raw,
        &BoundaryPersonaState::default(),
        &RelationalBoundaryState::default(),
        77,
    );
    assert!(parsed.refresh);
    assert!(parsed.rationale.contains("boundary settled"));
    let persona = parsed.boundary_persona.expect("persona");
    assert_eq!(persona.posture, BoundaryPersonaPosture::Warm);
    assert_eq!(
        persona.disclosure_style,
        BoundaryDisclosureStyle::SummaryFirst
    );
    assert_eq!(persona.relation_maturity, 62);
    assert_eq!(persona.updated_at, 77);
    let relational = parsed.relational_state.expect("relational state");
    assert_eq!(relational.trust_level, 67);
    assert_eq!(relational.updated_at, 77);
}
