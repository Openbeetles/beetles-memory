use super::*;

fn safe_ref(byte: char) -> P8SemanticSafeCandidateRef {
    P8SemanticSafeCandidateRef(format!(
        "{SAFE_CANDIDATE_PREFIX}{}",
        byte.to_string().repeat(64)
    ))
}

#[test]
fn lineage_and_dynamic_counterfactuals_preserve_every_terminal_suppression() {
    for reason in [
        GovernedRecallEligibilityReason::Invalidated,
        GovernedRecallEligibilityReason::Deleted,
        GovernedRecallEligibilityReason::Forgotten,
    ] {
        let input = P8SemanticLongTermCounterfactualInput {
            binding: P8SemanticSafeCandidateBinding {
                candidate_ref: safe_ref('a'),
                candidate_kind: P8SemanticSafeCandidateKind::CounterfactualSafeOnly,
                primary_reason: Some(reason),
                suppression_reasons: vec![reason],
                selected: false,
                rendered: false,
            },
            owner_group_ref: safe_ref('b'),
            predecessor: Some(safe_ref('c')),
            predecessor_reason: Some(GovernedRecallEligibilityReason::Obsolete),
            predecessor_provider_content: None,
            successor: None,
            provider_content: "safe provider content".into(),
        };
        for key in [
            P8SemanticOffRunKey::UpdateLineageOff,
            P8SemanticOffRunKey::DynamicStateConsolidationOff,
        ] {
            let bindings = safe_counterfactual_bindings(key, std::slice::from_ref(&input));
            assert_eq!(bindings.len(), 1);
            assert_eq!(bindings[0].primary_reason, Some(reason));
            assert_eq!(bindings[0].suppression_reasons, vec![reason]);
            assert!(!bindings[0].selected);
            assert!(!bindings[0].rendered);
        }
    }
}
