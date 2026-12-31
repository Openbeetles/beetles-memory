//! Contract tests for `H-02` / `NV-14`: `ProceduralReconciliationTriggerV1::SourceChange`
//! permits `MemoryMutationOperationKind::SoulRevision` iff all changes belong to `LongTerm`.

use bm_core::memory::{
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    ProceduralReconciliationTriggerV1, ProceduralReconciliationWorkV1, ProceduralSourcePostImageV1,
    ProceduralSourceTransitionV1, ProceduralSubjectScopeV1,
};

fn scope() -> ProceduralSubjectScopeV1 {
    ProceduralSubjectScopeV1 {
        memory_space_id: "space-h02".into(),
        mounted_subject_id: "agent-h02".into(),
    }
}

fn soul_revision_op() -> MemoryMutationOperationIdentity {
    MemoryMutationOperationIdentity::new(
        "op-composite-soul-ltm-1",
        "space-h02",
        "agent-h02",
        "agent-h02",
        MemoryMutationOperationKind::SoulRevision,
    )
    .unwrap()
}

fn make_change(plane: GovernedMemoryOwnerPlane, id: &str) -> ProceduralSourceTransitionV1 {
    let owner_ref = GovernedMemoryOwnerRef::new(plane, id);
    let before = ProceduralSourcePostImageV1::Present {
        revision: GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1).unwrap(),
        content_digest: format!("sha256:{}", "a".repeat(64)),
    };
    let after = ProceduralSourcePostImageV1::Present {
        revision: GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 2).unwrap(),
        content_digest: format!("sha256:{}", "b".repeat(64)),
    };
    ProceduralSourceTransitionV1 {
        owner_ref,
        before,
        after,
    }
}

#[test]
fn nv14_source_change_accepts_soul_revision_for_long_term_changes() {
    let work = ProceduralReconciliationWorkV1 {
        scope: scope(),
        target_epoch: 2,
        trigger: ProceduralReconciliationTriggerV1::SourceChange {
            transaction_id: "tx-h02-composite".into(),
            operation: Some(soul_revision_op()),
            changes: vec![make_change(GovernedMemoryOwnerPlane::LongTerm, "ltm-1")],
        },
    };
    assert!(work.reference().is_ok());
}

#[test]
fn nv14_source_change_rejects_soul_revision_when_non_long_term_change_present() {
    let work = ProceduralReconciliationWorkV1 {
        scope: scope(),
        target_epoch: 2,
        trigger: ProceduralReconciliationTriggerV1::SourceChange {
            transaction_id: "tx-h02-bad-plane".into(),
            operation: Some(soul_revision_op()),
            changes: vec![make_change(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                "ev-1",
            )],
        },
    };
    assert!(work.reference().is_err());

    let mut mixed = vec![
        make_change(GovernedMemoryOwnerPlane::EvidenceDocument, "ev-2"),
        make_change(GovernedMemoryOwnerPlane::LongTerm, "ltm-2"),
    ];
    mixed.sort_by(|a, b| a.owner_ref.cmp(&b.owner_ref));
    let mixed_work = ProceduralReconciliationWorkV1 {
        scope: scope(),
        target_epoch: 2,
        trigger: ProceduralReconciliationTriggerV1::SourceChange {
            transaction_id: "tx-h02-mixed".into(),
            operation: Some(soul_revision_op()),
            changes: mixed,
        },
    };
    assert!(mixed_work.reference().is_err());
}
