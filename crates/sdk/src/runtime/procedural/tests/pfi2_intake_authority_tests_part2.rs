use super::*;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::runtime::recall_immutable_session_tests::recall_immutable_session_observer_tests::ObservedStoreEngine;

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn pfi2_skill_control_rejects_foreign_owner_before_reading_its_body() {
    use crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE;
    let base = platform();
    let a = shared_source_runtime(&base, "pfi2-agent", false);
    let b = shared_source_runtime(&base, "pfi2-agent-b", false);
    b.seed_runtime_skills_for_replay(
        vec![crate::GovernedRuntimeSkillWriteInput {
            write: bm_core::skills::RuntimeSkillWrite {
                name: "runtime_skill__foreign".into(),
                title: "Foreign skill".into(),
                topic: "private synthetic workflow".into(),
                summary: "Synthetic B method".into(),
                content: "1. Read the B-only synthetic input\n2. Validate the B-only output".into(),
                citations: vec!["synthetic-b".into()],
                source_chat_id: Some(b.scope().chat_id.clone()),
                observed_at: 1_800_000_000,
            },
            creation_ref: bm_core::skills::RuntimeSkillCreationRef::ReplayPromotion {
                candidate_ref: "synthetic-b".into(),
                verification_receipt_digest: format!("sha256:{}", "0".repeat(64)),
            },
            privacy_class: MemoryPrivacyClass::SharedWithSubject,
        }],
        bm_core::skills::RuntimeSkillOwningScope::Subject {
            mounted_subject_id: b.subject_id().into(),
        },
    )
    .unwrap();
    let (foreign_key, _) = base
        .read_json_namespace(RUNTIME_SKILL_RECORD_NAMESPACE)
        .unwrap()
        .pop()
        .expect("real foreign owner positive");
    let observer = Arc::new(ObservedStoreEngine::new(base.storage().backend()));
    let observed = observer.wrap_platform(&base);
    let before = image(&base);
    observer.begin_source_read_observation();
    let mut gplan = crate::runtime::scoped_adapters::governed_commit::GovernedMutationPlan::new(
        "foreign-skill-control",
        "runtime_skill.retire",
        a.memory_write_transaction_scope(),
    );
    gplan
        .mutations
        .push(crate::storage::types::Mutation::DeleteJson {
            namespace: RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
            key: foreign_key.clone(),
        });
    let result = observed.commit_governed_mutation_plan(gplan);
    assert!(result.is_err(), "foreign control must fail closed");
    assert!(
        !observer
            .requested_json_keys()
            .contains(&(RUNTIME_SKILL_RECORD_NAMESPACE.to_string(), foreign_key)),
        "foreign skill body must never be requested during planning"
    );
    assert_eq!(image(&base), before);
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn pfi2_corrupt_source_dependent_index_never_reads_other_subject_bodies() {
    use crate::runtime::recall_store::{
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE as LEDGER,
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE as INDEX,
    };
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-source-reads-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    let profile = platform().config().profile;
    for backend in ["memory", "sqlite"] {
        let config = match backend {
            "memory" => crate::StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                crate::StoreBackendConfig::sqlite(directory.0.join("sqlite.db"), profile).unwrap()
            }
            _ => unreachable!(),
        };
        let base = StorePlatform::open(config).unwrap();
        let a = shared_source_runtime(&base, "pfi2-agent", false);
        a.write(shared_sources(&a, 1)).unwrap();
        let b_governor = shared_source_runtime(&base, "pfi2-agent-b", true);
        let mut spec = grant(&b_governor).binding.spec;
        spec.binding_id = "source-b".into();
        spec.claims.execution_facts = false;
        spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
            source_revision: GovernedOwnerRevisionRef::try_new(
                GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    "shared-method-a",
                ),
                1,
            )
            .unwrap(),
        };
        let b = b_governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "register-source-b".into(),
                spec,
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
            })
            .unwrap();
        let c = shared_source_runtime(&base, "pfi2-agent-c", false);
        let c_governor = shared_source_runtime(&base, "pfi2-agent-c", true);
        let c_producer = grant(&c_governor);
        let capability = c_governor
            .procedural_submission_capability(&c_producer.binding.revision_ref().unwrap())
            .unwrap();
        let mut turn = request(&c, "private-c-turn");
        turn.turn.conversation.chat_id = c.scope().chat_id.clone();
        turn.turn.conversation.conversation_id = Some(c.scope().chat_id.clone());
        let report = c
            .finalize_turn_with_procedural_evidence(&capability, turn)
            .unwrap();
        let claimed = c
            .claim_due_procedural_feedback_job(
                &report.procedural_learning.job_id.unwrap(),
                "private-c-worker",
                1_800_000_060,
            )
            .unwrap();
        c.run_claimed_procedural_feedback_job(&claimed, "private-c-worker")
            .unwrap();
        let completed = base
            .procedural_store()
            .read_job(&claimed.job_id)
            .unwrap()
            .unwrap();
        let c_materials = base
            .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
            .unwrap()
            .into_iter()
            .filter(|(_, value)| {
                serde_json::from_value::<AgentToolExperienceRevisionMaterialV4>(value.clone())
                    .unwrap()
                    .owning_scope
                    == bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                        mounted_subject_id: c.subject_id().into(),
                    }
            })
            .collect::<Vec<_>>();
        assert!(
            !c_materials.is_empty(),
            "foreign body negative needs a real learned positive"
        );
        let b_key = b.binding.spec.scope.scope_index_key().unwrap();
        let before_index = base
            .read_json_docs_by_keys(INDEX, std::slice::from_ref(&b_key))
            .unwrap()
            .pop()
            .unwrap()
            .1;
        let c_key = c_producer.binding.spec.scope.scope_index_key().unwrap();
        let c_index: ProceduralFeedbackScopeIndexV2 = serde_json::from_value(
            base.read_json_docs_by_keys(INDEX, std::slice::from_ref(&c_key))
                .unwrap()
                .pop()
                .unwrap()
                .1,
        )
        .unwrap();
        let mut corrupted: ProceduralFeedbackScopeIndexV2 =
            serde_json::from_value(before_index.clone()).unwrap();
        corrupted.recent_terminal_jobs.push(
            c_index
                .recent_terminal_jobs
                .iter()
                .find(|item| item.job_id == completed.job_id)
                .unwrap()
                .clone(),
        );
        corrupted.validate().unwrap();
        base.storage()
            .commit(
                crate::storage::types::WriteBatch::new("tamper-scope-index")
                    .with_privilege(crate::storage::types::WritePrivilege::Standard)
                    .with_mutation(crate::storage::types::Mutation::PutJson {
                        namespace: INDEX.to_string(),
                        key: b_key.clone(),
                        value: serde_json::to_value(corrupted).unwrap(),
                    }),
            )
            .unwrap();
        let observer = Arc::new(ObservedStoreEngine::new(base.storage().backend()));
        let observed_platform = observer.wrap_platform(&base);
        let observed_a = shared_source_runtime(&observed_platform, "pfi2-agent", false);
        let before = image(&base);
        observer.begin_source_read_observation();
        let error = observed_a
            .write(shared_sources(&observed_a, 2))
            .expect_err("foreign dependency must fail before body read");
        assert_eq!(error.stage(), "procedural_source_closure_repair_required");
        let requested = observer.requested_json_keys();
        assert!(
            requested.contains(&(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
                completed.job_id.clone()
            )),
            "test must reach the conflicting job identity"
        );
        let source = completed.feedback_source().unwrap();
        let transcript_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &ConversationKey::new(
                &source.identity.memory_space_id,
                &source.identity.channel_id,
                &source.identity.conversation_id,
            )
            .unwrap(),
            &source.identity.mounted_subject_id,
            &source.identity.turn_id,
        );
        assert!(
            !requested.contains(&(
                crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                transcript_key
            )),
            "foreign transcript body was requested"
        );
        assert!(
            !requested.contains(&(LEDGER.into(), completed.job_id)),
            "foreign contribution ledger was requested"
        );
        for (doc_key, _) in c_materials {
            assert!(
                !requested.contains(&(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
                    doc_key
                )),
                "foreign learned body was requested"
            );
        }
        assert!(
            image(&base) == before,
            "read rejection cannot modify any owner or event"
        );
        base.storage()
            .commit(
                crate::storage::types::WriteBatch::new("restore-scope-index")
                    .with_privilege(crate::storage::types::WritePrivilege::Standard)
                    .with_mutation(crate::storage::types::Mutation::PutJson {
                        namespace: INDEX.to_string(),
                        key: b_key,
                        value: before_index,
                    }),
            )
            .unwrap();
        observed_a.write(shared_sources(&observed_a, 2)).unwrap();
    }
}

#[test]
fn pfi2_source_delete_is_atomic_irreversible_and_reopen_preserves_identity() {
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-source-delete-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    let profile = platform().config().profile;
    for backend in ["memory", "sqlite"] {
        let config = match backend {
            "memory" => crate::StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                crate::StoreBackendConfig::sqlite(directory.0.join("sqlite.db"), profile).unwrap()
            }
            _ => unreachable!(),
        };
        let platform = StorePlatform::open(config.clone()).unwrap();
        let memory = shared_source_runtime(&platform, "pfi2-agent", false);
        memory.write(shared_sources(&memory, 1)).unwrap();
        let delete = |expected| MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: ["shared-method-a", "shared-method-b"]
                .into_iter()
                .map(|id| MemoryEvidenceDocumentMutation::Delete {
                    owner: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                        bm_core::memory::GovernedMemoryOwnerRef::new(
                            bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument,
                            id,
                        ),
                        expected,
                    )
                    .unwrap(),
                    scope: bm_core::memory::EvidenceDocumentScope::SpaceShared,
                })
                .collect(),
        };
        let before = image(&platform);
        assert!(memory.write(delete(2)).is_err());
        assert_eq!(
            image(&platform),
            before,
            "stale source deletion cannot modify source/root/event"
        );
        memory.write(delete(1)).unwrap();
        assert!(platform
            .read_json_namespace(crate::runtime::recall_store::evidence_manifest::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
            .unwrap()
            .is_empty());
        let roots = platform
            .read_json_namespace(
                crate::runtime::recall_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
            )
            .unwrap();
        assert!(!roots.is_empty());
        for (_, value) in &roots {
            let root: ProceduralSourceDependentsRootV1 =
                serde_json::from_value(value.clone()).unwrap();
            root.validate().unwrap();
            assert_eq!(root.current, ProceduralSourcePostImageV1::Deleted);
            assert!(matches!(
                root.last_change.before,
                Some(ProceduralSourcePostImageV1::Present { .. })
            ));
        }
        drop(memory);
        let platform = if backend == "memory" {
            platform
        } else {
            drop(platform);
            StorePlatform::open(config).unwrap()
        };
        assert_eq!(
            platform
                .read_json_namespace(
                    crate::runtime::recall_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
                )
                .unwrap(),
            roots
        );
        let memory = shared_source_runtime(&platform, "pfi2-agent", false);
        let deleted = image(&platform);
        let error = memory
            .write(shared_sources(&memory, 2))
            .expect_err("deleted source ID cannot be recreated");
        let Error::Other { source, .. } = error else {
            panic!("source deletion must return a typed lifecycle error: {error:?}");
        };
        assert_eq!(
            source.downcast_ref::<GovernedSourceLifecycleError>(),
            Some(&GovernedSourceLifecycleError::DeletedIdentityCannotBeRecreated)
        );
        assert_eq!(
            image(&platform),
            deleted,
            "failed recreation must preserve tombstone, receipts and events"
        );
    }
}

#[test]
fn pfi2_long_term_source_respects_current_staleness_and_exact_correction() {
    for change in ["corrected", "stale", "revised"] {
        let corrected = change == "corrected";
        let platform = platform();
        let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
        let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
        let draft = LongTermMemoryDraft {
            kind: LongTermMemoryKind::Fact,
            topic: "synthetic method foundation".into(),
            content: "The synthetic extraction requires field validation.".into(),
            keywords: vec!["extraction".into()],
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some("pfi2-chat".into()),
            source_type: None,
            source_scope: None,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: LongTermMemoryProvenance::new(
                MemoryEvidenceAuthority::ProgramMemoryCanonical,
            ),
            confidence: None,
            freshness: None,
            stale_hint: None,
            supporting_citations: vec!["synthetic:pfi2-source".into()],
            canonical_entities: vec![],
            evidence_count: Some(1),
            observed_at: Some(1_799_999_900),
            source_revision: Some(1),
            governed_evidence_refs: Vec::new(),
        };
        memory
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![draft.clone()],
                    deletes: vec![],
                    skill_writes: vec![],
                },
            })
            .unwrap();
        let entry = memory
            .list_long_term_memory(MemoryLongTermListRequest {
                query: LongTermMemoryQuery::default(),
                cursor: None,
                limit: 10,
                view: MemoryLongTermControlView::HostUi,
            })
            .unwrap()
            .records
            .pop()
            .unwrap()
            .record;
        let mut spec = grant(&governor).binding.spec;
        spec.binding_id = "long-term-source".into();
        spec.claims.execution_facts = false;
        spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
            source_revision: GovernedOwnerRevisionRef::try_new(
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, &entry.id),
                entry.owner_revision,
            )
            .unwrap(),
        };
        let registered = governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "register-long-term-source".into(),
                spec,
                state: ProceduralProducerStateV1::Active,
                expected_revision: None,
            })
            .unwrap();
        let capability = governor
            .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
            .unwrap();
        assert!(memory.procedural_submission_context(&capability).is_ok());
        if change == "revised" {
            let mut updated = draft;
            updated.content =
                "The synthetic extraction requires field validation and a result check.".into();
            updated.source_revision = Some(2);
            memory
                .write(MemoryWriteRequest::LongTermExtraction {
                    extraction: ParsedLongTermMemoryExtraction {
                        upserts: vec![updated],
                        deletes: vec![],
                        skill_writes: vec![],
                    },
                })
                .unwrap();
            let updated = memory
                .list_long_term_memory(MemoryLongTermListRequest {
                    query: LongTermMemoryQuery::default(),
                    cursor: None,
                    limit: 10,
                    view: MemoryLongTermControlView::HostUi,
                })
                .unwrap()
                .records
                .into_iter()
                .find(|record| record.record.id == entry.id)
                .unwrap()
                .record;
            assert!(
                updated.owner_revision > entry.owner_revision,
                "the retained-source positive must advance the real owner"
            );
        } else {
            let operation = if corrected {
                let mut replacement = draft;
                replacement.content =
                    "The previous synthetic extraction requirement was incorrect.".into();
                MemoryLongTermMutation::Correct {
                    target: MemoryLongTermTarget::RecordId(entry.id.clone()),
                    replacement,
                }
            } else {
                MemoryLongTermMutation::MarkStale {
                    target: MemoryLongTermTarget::RecordId(entry.id.clone()),
                    stale_hint: LongTermMemoryStaleHint::VerifyAgainstCurrentState,
                }
            };
            memory
                .mutate_long_term_memory(MemoryLongTermMutationRequest {
                    operation,
                    reason: "synthetic source governance".into(),
                    dry_run: false,
                    mode_input: RuntimeLifecycleModeInput::default(),
                })
                .unwrap();
        }
        let before = image(&platform);
        assert_eq!(
            memory.procedural_submission_context(&capability).is_ok(),
            change == "revised",
            "retained material must use exact lifecycle semantics: {change}"
        );
        let mut next = registered.binding.spec.clone();
        next.binding_id = "regrant-old-long-term-source".into();
        assert_eq!(
            governor
                .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                    operation_id: "regrant-obsolete-source".into(),
                    spec: next,
                    state: ProceduralProducerStateV1::Active,
                    expected_revision: None,
                })
                .is_ok(),
            change == "revised"
        );
        if change != "revised" {
            assert_eq!(image(&platform), before);
        }
    }
}

#[test]
fn pfi2_human_confirmation_requires_the_actual_human_actor() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let human_id = governor
        .subject_registry()
        .primary_human_user()
        .unwrap()
        .subject_id
        .clone();
    let human = runtime(&platform, &human_id);
    let mut spec = grant(&governor).binding.spec;
    spec.binding_id = "human-declarations".into();
    spec.source_authority = ProceduralProducerSourceAuthorityV1::HumanUser {
        subject_id: human_id.clone(),
    };
    let registered = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-human".into(),
            spec,
            state: ProceduralProducerStateV1::Active,
            expected_revision: None,
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let mut confirmed = request(&human, "real-human-confirmed");
    confirmed.learning.human_confirmation_operation_id = Some("confirm-real-human-evidence".into());
    human
        .finalize_turn_with_procedural_evidence(&capability, confirmed)
        .unwrap();
    let key = ConversationKey::new(human.memory_space_id(), "sdk.direct", "pfi2-chat").unwrap();
    let record = platform
        .get_turn(&key, human.subject_id(), "real-human-confirmed")
        .unwrap()
        .unwrap();
    let evidence = record.learning_evidence.unwrap();
    assert!(
        matches!(&evidence.authority, ProceduralFeedbackAuthorityV2::Producer {
            source_authority: ProceduralProducerSourceAuthorityV1::HumanUser { subject_id }, confirmation: Some(confirmation), ..
        } if subject_id == &human_id && confirmation.actor_subject_id == human_id
            && confirmation.operation_id == "confirm-real-human-evidence"
            && confirmation.evidence_digest == evidence.canonical_confirmation_payload_digest().unwrap())
    );
    let before = image(&platform);
    let mut forged = request(&memory, "forged-human-confirmation");
    forged.learning.human_confirmation_operation_id = Some("forged-confirmation".into());
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, forged)
        .is_err());
    assert_eq!(image(&platform), before);
    let declared = request(&human, "human-declared-not-confirmed");
    human
        .finalize_turn_with_procedural_evidence(&capability, declared)
        .unwrap();
    let evidence = platform
        .get_turn(&key, human.subject_id(), "human-declared-not-confirmed")
        .unwrap()
        .unwrap()
        .learning_evidence
        .unwrap();
    assert!(matches!(
        evidence.authority,
        ProceduralFeedbackAuthorityV2::Producer {
            confirmation: None,
            ..
        }
    ));
}

#[cfg(feature = "sqlite-store")]
fn set_test_sqlite_document(
    db: &rusqlite::Connection,
    doc: &(String, String, serde_json::Value),
    raw: &str,
) {
    assert_eq!(
        db.execute(
            "UPDATE bm_kv SET value_json = ?1 WHERE namespace = ?2 AND key = ?3",
            (raw, &doc.0, &doc.1)
        )
        .unwrap(),
        1
    );
}

#[cfg(feature = "sqlite-store")]
fn test_sqlite_document(
    db: &rusqlite::Connection,
    doc: &(String, String, serde_json::Value),
) -> String {
    db.query_row(
        "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
        (&doc.0, &doc.1),
        |row| row.get(0),
    )
    .unwrap()
}

#[cfg(feature = "sqlite-store")]
#[test]
fn pfi2_corrupt_sqlite_source_returns_only_safe_typed_error() {
    const PRIVATE_MARKER: &str = "synthetic-private-source-value-31415";
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-source-error-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::sqlite(root.0.join("store.db"), platform().config().profile)
            .unwrap(),
    )
    .unwrap();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let locator = "synthetic://pfi2/private-source-locator";
    let body = "1. Validate synthetic input.\n2. Check synthetic output.";
    let group = canonical_recall_evidence_group(locator);
    memory
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(GovernedEvidenceDocumentDraft {
                    memory_space_id: memory.memory_space_id().into(),
                    mounted_subject_id: memory.subject_id().into(),
                    document_id: "pfi2-safe-error-source".into(),
                    scope: Default::default(),
                    collection_id: None,
                    logical_document_id: None,
                    part_index: None,
                    part_count: None,
                    valid_from: None,
                    valid_until: None,
                    source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
                    source_locator: locator.into(),
                    canonical_evidence_group: group.clone(),
                    evidence_family_group: None,
                    source_revision: 1,
                    content_digest: governed_evidence_document_content_digest(
                        locator,
                        &group,
                        None,
                        body,
                        &[],
                    ),
                    body: body.into(),
                    chunks: vec![],
                    authority: MemoryEvidenceAuthority::WorldObservation,
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    observed_at: 1_799_999_900,
                }),
            }],
        })
        .unwrap();
    let mut spec = grant(&governor).binding.spec;
    spec.binding_id = "safe-error-source".into();
    spec.claims.execution_facts = false;
    spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
        source_revision: GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                "pfi2-safe-error-source",
            ),
            1,
        )
        .unwrap(),
    };
    let registered = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-safe-error-source".into(),
            spec,
            state: ProceduralProducerStateV1::Active,
            expected_revision: None,
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let candidate = |id: &str| {
        let mut input = request(&memory, id);
        input.learning.agent_tool_feedback[0]
            .execution_facts
            .clear();
        let method = &mut input.learning.agent_tool_feedback[0].method_evidence[0];
        method.execution_refs.clear();
        method.source_sensitivity = ProceduralSourceSensitivity::NonPrivate;
        method.body = body.into();
        input
    };
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(&capability, candidate("safe-source-positive"))
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
    let (doc_key, doc_value) = platform
        .read_json_namespace(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .unwrap()
        .pop()
        .unwrap();
    let doc = (
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        doc_key,
        doc_value,
    );
    let mut corrupted = doc.2.clone();
    corrupted["authority"] = serde_json::Value::String(PRIVATE_MARKER.into());
    let db = rusqlite::Connection::open(root.0.join("store.db")).unwrap();
    let corrupted_bytes = serde_json::to_string(&corrupted).unwrap();
    set_test_sqlite_document(&db, &doc, &corrupted_bytes);
    let unaffected_image = || {
        (
            crate::storage::schema::JSON_NAMESPACES
                .iter()
                .map(|spec| spec.namespace)
                .filter(|namespace| *namespace != GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
                .flat_map(|namespace| {
                    platform
                        .read_json_namespace(namespace)
                        .unwrap()
                        .into_iter()
                        .map(move |(key, value)| (namespace.to_string(), key, value))
                })
                .collect::<Vec<_>>(),
            platform.read_events().unwrap(),
        )
    };
    let before = unaffected_image();
    let error = memory
        .finalize_turn_with_procedural_evidence(&capability, candidate("corrupt-source-negative"))
        .err()
        .unwrap();
    let rendered = format!("{error}\n{error:?}");
    for denied in [PRIVATE_MARKER, locator, body, doc.1.as_str()] {
        assert!(
            !rendered.contains(denied),
            "source errors cannot disclose protected material or owner locators"
        );
    }
    let Error::Other { source, .. } = error else {
        panic!("the public failure must be typed");
    };
    let typed = source
        .downcast_ref::<crate::ProceduralLearningSdkError>()
        .unwrap();
    assert_eq!(
        typed.disposition,
        crate::ProceduralLearningSdkErrorDisposition::RepairRequired
    );
    assert!(std::error::Error::source(typed).is_none());
    assert_eq!(unaffected_image(), before);
    assert_eq!(test_sqlite_document(&db, &doc), corrupted_bytes);
}

#[test]
fn pfi2_producer_errors_identify_the_actual_public_operation() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let registered = grant(&governor);
    let mut spec = registered.binding.spec.clone();
    spec.scope.chat_id = "another-chat".into();
    let before = image(&platform);
    let error = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "invalid-scope-control".into(),
            spec,
            state: ProceduralProducerStateV1::Active,
            expected_revision: Some(registered.binding.revision_ref().unwrap()),
        })
        .unwrap_err();
    let Error::Other { source, .. } = error else {
        panic!("public control must return its typed error");
    };
    let typed = source
        .downcast_ref::<crate::ProceduralLearningSdkError>()
        .unwrap();
    assert_eq!(
        serde_json::to_value(typed.operation).unwrap(),
        "producer_control"
    );
    let error = memory
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .err()
        .unwrap();
    let Error::Other { source, .. } = error else {
        panic!("capability issue must return its typed error");
    };
    let typed = source
        .downcast_ref::<crate::ProceduralLearningSdkError>()
        .unwrap();
    assert_eq!(
        serde_json::to_value(typed.operation).unwrap(),
        "issue_submission_capability"
    );
    assert_eq!(
        typed.disposition,
        crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected
    );
    assert_eq!(image(&platform), before);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn pfi2_public_procedural_sqlite_errors_preserve_classification_without_leaking() {
    use crate::{ProceduralLearningErrorKeyV1 as Key, ProceduralLearningSdkOperation as Operation};
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = SyntheticDirectory(std::env::temp_dir().join(format!(
        "bm-pfi2-public-errors-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::sqlite(root.0.join("store.db"), platform().config().profile)
            .unwrap()
            .with_sqlite_journal_mode(crate::SqliteJournalMode::DeleteStrict)
            .with_lock_timeout(std::time::Duration::from_millis(40)),
    )
    .unwrap();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let reference = grant(&governor).binding.revision_ref().unwrap();
    let capability = governor
        .procedural_submission_capability(&reference)
        .unwrap();
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(&capability, request(&memory, "file-positive"))
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
    let before = image(&platform);
    let material = before
        .0
        .iter()
        .find(|doc| {
            doc.0 == crate::runtime::recall_store::PROCEDURAL_PRODUCER_BINDING_NAMESPACE
                && doc.1 == reference.material_key()
        })
        .unwrap();
    let path = root.0.join("store.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    let original = test_sqlite_document(&db, material);
    let mut observations = Vec::new();
    for (io_failure, expected) in [(true, Key::StoreUnavailable), (false, Key::RepairRequired)] {
        if io_failure {
            db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        } else {
            set_test_sqlite_document(
                &db,
                material,
                r#"{"synthetic-private-producer-marker":true}"#,
            );
        }
        let issued = governor
            .procedural_submission_capability(&reference)
            .err()
            .unwrap();
        let finalized = memory
            .finalize_turn_with_procedural_evidence(
                &capability,
                request(&memory, "sqlite-negative"),
            )
            .err()
            .unwrap();
        if io_failure {
            db.execute_batch("ROLLBACK").unwrap();
        } else {
            assert_eq!(
                test_sqlite_document(&db, material),
                r#"{"synthetic-private-producer-marker":true}"#
            );
            set_test_sqlite_document(&db, material, &original);
        }
        assert_eq!(
            image(&platform),
            before,
            "failed public calls must leave the full Store unchanged"
        );
        observations.push((issued, Operation::IssueSubmissionCapability, expected));
        observations.push((finalized, Operation::FinalizeTurn, expected));
    }
    for (error, operation, key) in observations {
        let rendered = format!("{error}\n{error:?}");
        for denied in [
            "synthetic-private-producer-marker",
            path.to_str().unwrap(),
            reference.binding_key.as_str(),
        ] {
            assert!(
                !rendered.contains(denied),
                "public failure leaked Store content or locator"
            );
        }
        let Error::Other { source, .. } = error else {
            panic!("public error must be typed");
        };
        let typed = source
            .downcast_ref::<crate::ProceduralLearningSdkError>()
            .unwrap();
        assert_eq!(typed.operation, operation);
        assert_eq!(typed.key, key);
        assert!(std::error::Error::source(typed).is_none());
    }
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(
                &capability,
                request(&memory, "sqlite-negative")
            )
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
}

#[test]
fn pfi2_public_finalize_expired_real_lease_is_safe_and_zero_write() {
    let platform = platform();
    let governor = shared_source_runtime(&platform, "pfi2-agent", true);
    let memory = shared_source_runtime(&platform, "pfi2-agent", false);
    memory.write(shared_sources(&memory, 1)).unwrap();
    let mut spec = grant(&governor).binding.spec;
    spec.binding_id = "expiry-source".into();
    spec.claims.execution_facts = false;
    spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
        source_revision: GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                "shared-method-a",
            ),
            1,
        )
        .unwrap(),
    };
    let registered = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-expiry-source".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec,
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let mut candidate = request(&memory, "expired-lease-turn");
    candidate.turn.conversation.chat_id = memory.scope().chat_id.clone();
    candidate.turn.conversation.conversation_id = Some(memory.scope().chat_id.clone());
    candidate.learning.agent_tool_feedback[0]
        .execution_facts
        .clear();
    candidate.learning.agent_tool_feedback[0].method_evidence[0]
        .execution_refs
        .clear();
    let before = image(&platform);
    let lease = memory.acquire_runtime_budget_lease().unwrap();
    let deadline = lease.report().resource_snapshot.observed_at_unix_secs
        + lease.report().resource_snapshot.ttl_ms.div_ceil(1000);
    let error = memory
        .execute_with_runtime_budget_lease(&lease, || {
            // Let a genuinely issued lease expire while it is active; no forged report or clock.
            while current_resource_unix_secs() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            memory.finalize_turn_with_procedural_evidence(&capability, candidate.clone())
        })
        .err()
        .unwrap();
    assert_eq!(image(&platform), before);
    let Error::Other { source, .. } = error else {
        panic!("public error must be typed");
    };
    let typed = source
        .downcast_ref::<crate::ProceduralLearningSdkError>()
        .expect("raw admission errors cannot escape the public procedural boundary");
    assert_eq!(
        typed.operation,
        crate::ProceduralLearningSdkOperation::FinalizeTurn
    );
    assert_eq!(
        typed.key,
        crate::ProceduralLearningErrorKeyV1::StoreUnavailable
    );
    assert!(std::error::Error::source(typed).is_none());
    memory.refresh_runtime_resource_snapshot().unwrap();
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(&capability, candidate)
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn pfi2_public_finalize_redacts_corrupt_transcript_intake_errors() {
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = SyntheticDirectory(std::env::temp_dir().join(format!(
        "bm-pfi2-transcript-error-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    )));
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::sqlite(root.0.join("store.db"), platform().config().profile)
            .unwrap(),
    )
    .unwrap();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let reference = grant(&governor).binding.revision_ref().unwrap();
    let capability = governor
        .procedural_submission_capability(&reference)
        .unwrap();
    let candidate = request(&memory, "transcript-corruption");
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(&capability, candidate.clone())
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
    let before = image(&platform);
    let doc = before
        .0
        .iter()
        .find(|doc| doc.0 == crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
        .unwrap();
    let db = rusqlite::Connection::open(root.0.join("store.db")).unwrap();
    let original = test_sqlite_document(&db, doc);
    let mut corrupted = doc.2.clone();
    const MARKER: &str = "synthetic-private-transcript-state-92653";
    corrupted["lifecycle_state"] = serde_json::Value::String(MARKER.into());
    let corrupted_bytes = serde_json::to_string(&corrupted).unwrap();
    set_test_sqlite_document(&db, doc, &corrupted_bytes);
    let error = memory
        .finalize_turn_with_procedural_evidence(&capability, candidate)
        .err()
        .unwrap();
    assert_eq!(test_sqlite_document(&db, doc), corrupted_bytes);
    set_test_sqlite_document(&db, doc, &original);
    assert_eq!(
        image(&platform),
        before,
        "intake errors cannot partially write"
    );
    assert!(
        !format!("{error}\n{error:?}").contains(MARKER),
        "raw transcript errors must not leave the public boundary"
    );
    let Error::Other { source, .. } = error else {
        panic!("public error must be typed");
    };
    let typed = source
        .downcast_ref::<crate::ProceduralLearningSdkError>()
        .unwrap();
    assert_eq!(
        typed.operation,
        crate::ProceduralLearningSdkOperation::FinalizeTurn
    );
    assert_eq!(
        typed.key,
        crate::ProceduralLearningErrorKeyV1::RepairRequired
    );
    assert!(std::error::Error::source(typed).is_none());
}

#[test]
fn pfi2_public_procedural_invalid_input_is_not_store_damage() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let reference = grant(&governor).binding.revision_ref().unwrap();
    let capability = governor
        .procedural_submission_capability(&reference)
        .unwrap();
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(&capability, request(&memory, "input-positive"))
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
    let before = image(&platform);
    let mut invalid_reference = reference;
    invalid_reference.binding_key.clear();
    let mut errors = vec![(
        governor
            .procedural_submission_capability(&invalid_reference)
            .err()
            .unwrap(),
        crate::ProceduralLearningSdkOperation::IssueSubmissionCapability,
        crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
        crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected,
    )];
    for mismatch in ["chat", "subject", "actor"] {
        let mut candidate = request(&memory, "invalid-input");
        match mismatch {
            "chat" => candidate.turn.conversation.chat_id = "foreign-chat".into(),
            "subject" => candidate.turn.subject = "foreign-subject".into(),
            "actor" => {
                candidate.turn.actor = Some(bm_core::memory::ActorAttribution {
                    actor_subject_id: Some("foreign-actor".into()),
                    ..bm_core::memory::ActorAttribution::for_subject(memory.subject_id())
                })
            }
            _ => unreachable!(),
        }
        errors.push((
            memory
                .finalize_turn_with_procedural_evidence(&capability, candidate)
                .err()
                .unwrap(),
            crate::ProceduralLearningSdkOperation::FinalizeTurn,
            crate::ProceduralLearningErrorKeyV1::ScopeMismatch,
            crate::ProceduralLearningSdkErrorDisposition::ContractRejected,
        ));
    }
    assert_eq!(image(&platform), before);
    for (error, operation, key, disposition) in errors {
        let Error::Other { source, .. } = error else {
            panic!("public input failure must be typed");
        };
        let typed = source
            .downcast_ref::<crate::ProceduralLearningSdkError>()
            .unwrap();
        assert_eq!(typed.operation, operation);
        assert_eq!(typed.key, key);
        assert_eq!(typed.disposition, disposition);
    }
}

#[test]
fn pfi2_submission_rechecks_the_current_governing_relationship() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let registered = grant(&governor);
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let positive = memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "governed-positive"))
        .unwrap();
    assert!(positive.transcript_commit.unwrap().committed);
    let positive_job = memory
        .claim_due_procedural_feedback_job(
            &positive.procedural_learning.job_id.unwrap(),
            "governance-worker",
            1_800_000_060,
        )
        .unwrap();
    memory
        .run_claimed_procedural_feedback_job(&positive_job, "governance-worker")
        .unwrap();
    assert!(!platform
        .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
        .unwrap()
        .is_empty());
    let queued = memory
        .finalize_turn_with_procedural_evidence(
            &capability,
            request(&memory, "governance-removed-before-apply"),
        )
        .unwrap();
    let claimed = memory
        .claim_due_procedural_feedback_job(
            &queued.procedural_learning.job_id.unwrap(),
            "governance-worker",
            1_800_000_060,
        )
        .unwrap();
    let mut graph = memory.subject_relationship_graph().clone();
    graph
        .edges
        .retain(|edge| edge.kind != SubjectRelationshipKind::Governs);
    let without_governance = runtime_with_graph(
        &platform,
        &default_agent_subject_id("pfi2-agent"),
        Some(graph),
    );
    assert_eq!(
        memory.governance_attachment_identity().unwrap(),
        without_governance.governance_attachment_identity().unwrap()
    );
    let before = image(&platform);
    assert!(
        without_governance
            .finalize_turn_with_procedural_evidence(
                &capability,
                request(&without_governance, "withdrawn-governance")
            )
            .is_err(),
        "a durable grant must not replace the current governing relationship"
    );
    assert_eq!(image(&platform), before);
    assert!(
        without_governance
            .run_claimed_procedural_feedback_job(&claimed, "governance-worker")
            .is_err(),
        "a previously claimed job must not replace the current governing relationship"
    );
    assert_eq!(image(&platform), before);
}

#[test]
fn pfi2_governor_can_revoke_after_the_tool_registry_is_unmounted() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let registered = grant(&governor);
    governor.delete_agent_tool_registry("pfi2-tools").unwrap();
    let revoked = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "revoke-unmounted-witness".into(),
            spec: registered.binding.spec.clone(),
            state: ProceduralProducerStateV1::Revoked,
            expected_revision: Some(registered.binding.revision_ref().unwrap()),
        })
        .expect("withdrawal must not require the withdrawn tool to be available");
    assert_eq!(revoked.binding.state, ProceduralProducerStateV1::Revoked);
    assert_eq!(revoked.binding.revision, 2);
}

#[test]
fn pfi2_failed_execution_applies_but_revocation_fences_a_claimed_job() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let registered = grant(&governor);
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let claim = |id: &str| {
        let finalized = memory
            .finalize_turn_with_procedural_evidence(&capability, request(&memory, id))
            .unwrap();
        memory
            .claim_due_procedural_feedback_job(
                &finalized.procedural_learning.job_id.unwrap(),
                "synthetic-worker",
                1_800_000_060,
            )
            .unwrap()
    };
    let first = claim("failed-positive");
    memory
        .run_claimed_procedural_feedback_job(&first, "synthetic-worker")
        .unwrap();
    let materials = platform
        .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
        .unwrap();
    assert!(
        !materials.is_empty(),
        "failed execution is genuine evidence, not an empty success-only aggregate"
    );
    assert!(materials.iter().any(|(_, value)| serde_json::from_value::<AgentToolExperienceRevisionMaterialV4>(value.clone()).is_ok_and(|material|
            matches!(material.body, bm_core::skills::AgentToolExperienceBodyV1::Execution { counts, .. } if counts.failed == 1 && counts.succeeded == 0))));
    let second = claim("claimed-before-revoke");
    governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "revoke-claimed-witness".into(),
            spec: registered.binding.spec.clone(),
            state: ProceduralProducerStateV1::Revoked,
            expected_revision: Some(registered.binding.revision_ref().unwrap()),
        })
        .unwrap();
    let before = image(&platform);
    assert!(
        memory
            .run_claimed_procedural_feedback_job(&second, "synthetic-worker")
            .is_err(),
        "a claimed job must not turn revoked declarations into new experience"
    );
    assert_eq!(image(&platform), before);
}

#[test]
fn pfi2_capability_survives_reopen_but_not_store_recreation_at_the_same_path() {
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-incarnation-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    std::fs::create_dir_all(&root.0).unwrap();
    let profile = platform().config().profile;
    let directory = root.0.join("sqlite");
    let config =
        crate::StoreBackendConfig::sqlite(directory.join("synthetic.db"), profile).unwrap();
    let (capability, original) = {
        let platform = StorePlatform::open(config.clone()).unwrap();
        let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
        let registered = grant(&governor);
        (
            governor
                .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
                .unwrap(),
            registered.binding,
        )
    };
    {
        let reopened = StorePlatform::open(config.clone()).unwrap();
        let memory = runtime(&reopened, &default_agent_subject_id("pfi2-agent"));
        assert!(
            memory
                .finalize_turn_with_procedural_evidence(
                    &capability,
                    request(&memory, "reopen-positive")
                )
                .unwrap()
                .transcript_commit
                .unwrap()
                .committed
        );
    }
    // Deliberately replace only this test-owned synthetic Store after all
    // handles close. No real or user-supplied path is accepted here.
    std::fs::remove_dir_all(&directory).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    let recreated = StorePlatform::open(config).unwrap();
    let governor = runtime(&recreated, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&recreated, &default_agent_subject_id("pfi2-agent"));
    let registered = grant(&governor);
    assert_eq!(
        registered.binding, original,
        "same-time reprovision must not accidentally distinguish the test by grant payload"
    );
    let before = image(&recreated);
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(
                &capability,
                request(&memory, "stale-incarnation")
            )
            .is_err(),
        "the old reporting capability must not authorize a new Store at the same filesystem path"
    );
    assert_eq!(image(&recreated), before);
    let fresh = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    assert!(
        memory
            .finalize_turn_with_procedural_evidence(
                &fresh,
                request(&memory, "new-incarnation-positive")
            )
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
}

#[test]
fn pfi2_reconciliation_first_page_closes_real_sources() {
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-pages-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    let profile = platform().config().profile;
    for backend in ["memory", "sqlite"] {
        let config = match backend {
            "memory" => crate::StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                crate::StoreBackendConfig::sqlite(directory.0.join("sqlite.db"), profile).unwrap()
            }
            _ => unreachable!(),
        };
        let mut platform = StorePlatform::open(config.clone()).unwrap();
        let mut governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
        let mut memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
        let registered = grant(&governor);
        let capability = governor
            .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
            .unwrap();
        let submitted = memory
            .finalize_turn_with_procedural_evidence(&capability, request(&memory, "page-source"))
            .unwrap();
        let source = memory
            .claim_due_procedural_feedback_job(
                &submitted.procedural_learning.job_id.unwrap(),
                "page-worker",
                1_800_000_060,
            )
            .unwrap();
        memory
            .run_claimed_procedural_feedback_job(&source, "page-worker")
            .unwrap();
        let revoked = governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "page-revoke".into(),
                expected_revision: Some(registered.binding.revision_ref().unwrap()),
                state: ProceduralProducerStateV1::Revoked,
                spec: registered.binding.spec.clone(),
            })
            .unwrap();
        let job = memory
            .discover_procedural_feedback_jobs(memory.governance_now_secs())
            .unwrap()
            .due
            .filter(|job| {
                matches!(
                    job.work,
                    bm_core::memory::ProceduralLearningWorkV1::Reconcile { .. }
                )
            })
            .unwrap();
        let claimed = memory
            .claim_due_procedural_feedback_job(&job.job_id, "page-worker", 1_800_000_060)
            .unwrap();
        let page = memory
            .run_claimed_procedural_reconciliation_job(&claimed, "page-worker")
            .unwrap();
        assert!(!page.completed);
        assert_eq!(
            page.job.status,
            ProceduralFeedbackJobStatusV1::ReadyToContinue
        );
        assert!(!page
            .job
            .checkpoint
            .as_ref()
            .unwrap()
            .verified_owners
            .is_empty());
        let producer_pin = page
            .job
            .checkpoint
            .as_ref()
            .unwrap()
            .dependencies
            .iter()
            .map(|pin| serde_json::to_value(pin).unwrap())
            .find(|pin| pin["kind"] == "producer")
            .unwrap();
        assert_eq!(producer_pin.get("original_revision"),
            Some(&serde_json::to_value(registered.binding.revision_ref().unwrap()).unwrap()),
            "a current producer revision must not replace the contribution's original source authority");
        assert_eq!(
            producer_pin["current_revision"],
            serde_json::to_value(revoked.binding.revision_ref().unwrap()).unwrap()
        );
        assert_eq!(
            producer_pin["permitted"], false,
            "the current revocation must remain explicit in the dependency proof"
        );
        let committed_image = image(&platform);
        let replay = memory
            .run_claimed_procedural_reconciliation_job(&claimed, "page-worker")
            .expect("a lost page response must replay before inspecting the new manifest");
        assert!(replay.replayed);
        assert_eq!(replay.receipt, page.receipt);
        assert_eq!(replay.job, page.job);
        assert_eq!(image(&platform), committed_image);
        let next_claim = memory
            .claim_due_procedural_feedback_job(&job.job_id, "next-page-worker", 1_800_000_060)
            .unwrap();
        let next = memory
            .run_claimed_procedural_reconciliation_job(&next_claim, "next-page-worker")
            .unwrap();
        let advanced_image = image(&platform);
        let old_replay = memory
            .run_claimed_procedural_reconciliation_job(&claimed, "page-worker")
            .unwrap();
        assert!(old_replay.replayed);
        assert_eq!(
            old_replay.receipt, page.receipt,
            "receipt identifies the original committed page"
        );
        assert_eq!(
            old_replay.job, next.job,
            "status is the actual durable progress, never a reconstructed old after-image"
        );
        assert_eq!(image(&platform), advanced_image);
        assert!(memory
            .run_claimed_procedural_reconciliation_job(&claimed, "other-worker")
            .is_err());
        assert_eq!(image(&platform), advanced_image);
        let other = runtime_in_chat(
            &platform,
            &system_governor_subject_id("pfi2-owner"),
            None,
            "new-chat-during-scan",
        );
        let mut spec = registered.binding.spec.clone();
        spec.scope = other.procedural_producer_scope();
        spec.binding_id = "producer-during-scan".into();
        other
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "add-scope-during-scan".into(),
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
                spec,
            })
            .unwrap();
        let restart_claim = memory
            .claim_due_procedural_feedback_job(&job.job_id, "restart-worker", 1_800_000_060)
            .unwrap();
        let restarted = memory
            .run_claimed_procedural_reconciliation_job(&restart_claim, "restart-worker")
            .expect("a legitimate same-epoch root change must restart the exact durable scan");
        let checkpoint = restarted.job.checkpoint.as_ref().unwrap();
        assert_eq!(checkpoint.page_number, 0);
        assert!(checkpoint.verified_owners.is_empty() && checkpoint.dependencies.is_empty());
        assert_eq!(restarted.job.work, next.job.work);
        assert_eq!(restarted.job.attempt_count, next.job.attempt_count);
        assert!(restarted.job.state_revision > next.job.state_revision);
        assert!(!restarted.completed);
        let restart_image = image(&platform);
        let restart_replay = memory
            .run_claimed_procedural_reconciliation_job(&restart_claim, "restart-worker")
            .unwrap();
        assert!(restart_replay.replayed);
        assert_eq!(restart_replay.job, restarted.job);
        assert_eq!(restart_replay.receipt, restarted.receipt);
        assert_eq!(image(&platform), restart_image);
        let capacity_claim = memory
            .claim_due_procedural_feedback_job(&job.job_id, "capacity-worker", 1_800_000_060)
            .unwrap();
        let blocked = memory
            .retry_claimed_procedural_feedback_job(
                &capacity_claim,
                "capacity-worker",
                ProceduralFeedbackErrorClassV1::BudgetExceeded,
            )
            .unwrap();
        assert_eq!(
            serde_json::to_value(blocked.status).unwrap(),
            "blocked_capacity",
            "deterministic reconciliation capacity failure must not consume transient retries"
        );
        assert_eq!(blocked.attempt_count, capacity_claim.attempt_count);
        assert!(
            blocked.next_attempt_at.is_none()
                && blocked.lease_owner.is_none()
                && blocked.terminal_at.is_none()
        );
        assert!(!memory
            .discover_procedural_feedback_jobs(memory.governance_now_secs())
            .unwrap()
            .due
            .is_some_and(|candidate| candidate.job_id == job.job_id));
        if backend != "memory" {
            drop(memory);
            drop(governor);
            drop(other);
            drop(platform);
            platform = StorePlatform::open(config.clone()).unwrap();
            governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
            memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
            assert_eq!(
                platform
                    .procedural_store()
                    .read_job(&job.job_id)
                    .unwrap()
                    .unwrap(),
                blocked
            );
            assert!(
                !memory
                    .discover_procedural_feedback_jobs(memory.governance_now_secs())
                    .unwrap()
                    .due
                    .is_some_and(|candidate| candidate.job_id == job.job_id),
                "{backend}: runtime reopen must not implicitly resume capacity work"
            );
        }
        let resume_request = crate::MemoryProceduralReconciliationResumeRequest {
            operation_id: "explicit-capacity-resume".into(),
            job_id: job.job_id.clone(),
            expected_state_revision: blocked.state_revision,
        };
        let blocked_image = image(&platform);
        assert!(
            memory
                .resume_procedural_reconciliation(resume_request.clone())
                .is_err(),
            "a worker cannot upgrade itself to the SystemGovernor"
        );
        assert!(memory
            .claim_due_procedural_feedback_job(&job.job_id, "bypass-block", 1_800_000_060)
            .is_err());
        assert_eq!(image(&platform), blocked_image);
        let wake = Arc::new(super::scheduling::WakeCounter::default());
        governor.register_learning_wake_sink(wake.clone());
        let resumed = governor
            .resume_procedural_reconciliation(resume_request.clone())
            .unwrap();
        assert!(!resumed.replayed);
        assert_eq!(wake.count(), 1);
        assert_eq!(
            memory
                .discover_procedural_feedback_jobs(memory.governance_now_secs())
                .unwrap()
                .due
                .unwrap()
                .job_id,
            resumed.job.job_id
        );
        assert_eq!(
            resumed.job.status,
            ProceduralFeedbackJobStatusV1::ReadyToContinue
        );
        assert_eq!(resumed.job.attempt_count, blocked.attempt_count);
        assert_eq!(resumed.job.work, blocked.work);
        assert_eq!(resumed.job.checkpoint.as_ref().unwrap().page_number, 0);
        let resumed_image = image(&platform);
        let resume_replay = governor
            .resume_procedural_reconciliation(resume_request)
            .unwrap();
        assert!(resume_replay.replayed);
        assert_eq!(wake.count(), 1);
        assert_eq!(resume_replay.job, resumed.job);
        assert_eq!(resume_replay.receipt, resumed.receipt);
        assert_eq!(image(&platform), resumed_image);
        let mut final_page = None;
        for _ in 0..16 {
            let claim = memory
                .claim_due_procedural_feedback_job(
                    &job.job_id,
                    "resumed-page-worker",
                    1_800_000_060,
                )
                .unwrap();
            let page = memory
                .run_claimed_procedural_reconciliation_job(&claim, "resumed-page-worker")
                .unwrap();
            assert_eq!(page.job.attempt_count, blocked.attempt_count);
            if page.completed {
                final_page = Some((claim, page));
                break;
            }
        }
        let (final_claim, final_page) =
            final_page.expect("resumed work must actually finish its complete inventory");
        assert!(!final_page
            .job
            .checkpoint
            .as_ref()
            .unwrap()
            .verified_owners
            .is_empty());
        let final_image = image(&platform);
        let final_replay = memory
            .run_claimed_procedural_reconciliation_job(&final_claim, "resumed-page-worker")
            .unwrap();
        assert!(final_replay.completed && final_replay.replayed);
        assert_eq!(final_replay.receipt, final_page.receipt);
        let old_replay = memory
            .run_claimed_procedural_reconciliation_job(&claimed, "page-worker")
            .unwrap();
        assert!(
            !old_replay.completed && old_replay.replayed,
            "later job completion is not completion by the old page operation"
        );
        assert_eq!(old_replay.job, final_page.job);
        assert_eq!(image(&platform), final_image);
        let mut fresh_spec = registered.binding.spec.clone();
        fresh_spec.binding_id = "capacity-supersession-producer".into();
        let fresh = governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "fresh-producer-for-capacity".into(),
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
                spec: fresh_spec.clone(),
            })
            .unwrap();
        fresh_spec.claims.method_declarations = false;
        let narrowed = governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "new-epoch-for-capacity".into(),
                expected_revision: Some(fresh.binding.revision_ref().unwrap()),
                state: ProceduralProducerStateV1::Active,
                spec: fresh_spec.clone(),
            })
            .unwrap();
        let newer = memory
            .discover_procedural_feedback_jobs(memory.governance_now_secs())
            .unwrap()
            .due
            .filter(|candidate| {
                matches!(candidate.work, ProceduralLearningWorkV1::Reconcile { .. })
            })
            .unwrap();
        let blocked_claim = memory
            .claim_due_procedural_feedback_job(&newer.job_id, "blocked-epoch-worker", 1_800_000_060)
            .unwrap();
        let blocked_epoch = memory
            .retry_claimed_procedural_feedback_job(
                &blocked_claim,
                "blocked-epoch-worker",
                ProceduralFeedbackErrorClassV1::BudgetExceeded,
            )
            .unwrap();
        governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "revoke-while-capacity-blocked".into(),
                expected_revision: Some(narrowed.binding.revision_ref().unwrap()),
                state: ProceduralProducerStateV1::Revoked,
                spec: fresh_spec,
            })
            .expect("capacity exhaustion must not prevent a later authority revocation");
        let cancelled = platform
            .procedural_store()
            .read_job(&newer.job_id)
            .unwrap()
            .unwrap();
        assert_eq!(cancelled.status, ProceduralFeedbackJobStatusV1::Cancelled);
        assert_eq!(cancelled.work, blocked_epoch.work);
        let superseded_image = image(&platform);
        assert!(governor
            .resume_procedural_reconciliation(crate::MemoryProceduralReconciliationResumeRequest {
                operation_id: "must-not-resume-old-epoch".into(),
                job_id: newer.job_id,
                expected_state_revision: blocked_epoch.state_revision,
            })
            .is_err());
        assert_eq!(image(&platform), superseded_image);
        drop(memory);
        drop(governor);
        drop(platform);
        if backend != "memory" {
            let reopened = StorePlatform::open(config).unwrap();
            assert_eq!(
                reopened
                    .procedural_store()
                    .read_job(&job.job_id)
                    .unwrap()
                    .unwrap(),
                final_page.job
            );
            if backend == "sqlite" {
                let consumer = runtime(&reopened, &default_agent_subject_id("pfi2-agent"));
                let connection = rusqlite::Connection::open(directory.0.join("sqlite.db")).unwrap();
                assert_eq!(
                    connection
                        .execute(
                            "DELETE FROM bm_kv WHERE namespace = 'memory_mutation_receipts' AND key = ?1",
                            [page.receipt.identity.storage_key()]
                        )
                        .unwrap(),
                    1
                );
                let corrupt = image(&reopened);
                assert!(
                    consumer
                        .run_claimed_procedural_reconciliation_job(&claimed, "page-worker")
                        .is_err(),
                    "missing immutable old-page receipt must not allow re-planning an old claim"
                );
                assert!(
                    image(&reopened) == corrupt,
                    "old claim minted replacement proof"
                );
            }
        }
    }
}

#[test]
fn pfi2_authority_cancellation_is_atomic_and_survives_persistent_reopen() {
    struct NoProvider;
    impl crate::GovernanceExecutionPort for NoProvider {
        fn execute(
            &mut self,
            _: &crate::AuthorizedGovernanceEnvelope,
            _: &crate::ImmutableGovernanceExecutionBinding,
            _: &crate::GovernanceEgressAuthority,
            _: &mut dyn crate::GovernanceExecutionOperation,
        ) -> std::result::Result<(), crate::GovernanceExecutionPortFailure> {
            panic!("procedural cancellation must never invoke a Provider")
        }
    }
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-cancel-reopen-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    let profile = platform().config().profile;
    for backend in ["memory", "sqlite"] {
        let config = match backend {
            "memory" => crate::StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                crate::StoreBackendConfig::sqlite(root.0.join("sqlite.db"), profile).unwrap()
            }
            _ => unreachable!(),
        };
        let platform = StorePlatform::open(config.clone()).unwrap();
        let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
        let memory = Arc::new(runtime(&platform, &default_agent_subject_id("pfi2-agent")));
        let registered = grant(&governor);
        let capability = governor
            .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
            .unwrap();
        let positive = memory
            .finalize_turn_with_procedural_evidence(
                &capability,
                request(&memory, "cancel-positive"),
            )
            .unwrap();
        let positive_job = memory
            .claim_due_procedural_feedback_job(
                &positive.procedural_learning.job_id.unwrap(),
                "positive-worker",
                1_800_000_060,
            )
            .unwrap();
        memory
            .run_claimed_procedural_feedback_job(&positive_job, "positive-worker")
            .unwrap();
        assert!(!platform
            .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
            .unwrap()
            .is_empty());
        let queued = memory
            .finalize_turn_with_procedural_evidence(
                &capability,
                request(&memory, "cancel-after-grant"),
            )
            .unwrap();
        let job_id = queued.procedural_learning.job_id.unwrap();
        governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "cancel-producer-revoke".into(),
                expected_revision: Some(registered.binding.revision_ref().unwrap()),
                state: ProceduralProducerStateV1::Revoked,
                spec: registered.binding.spec,
            })
            .unwrap();
        let engine = crate::MemoryLearningEngine::attach(memory.clone()).unwrap();
        let mut cancellation = None;
        for _ in 0..16 {
            let before_materials = platform
                .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
                .unwrap();
            match *engine
                .run_due_cycle(
                    crate::MemoryLearningCycleRequest {
                        lease_owner: "cancel-worker".into(),
                        lease_duration_secs: 60,
                    },
                    &mut NoProvider,
                )
                .unwrap()
                .outcome
            {
                crate::MemoryLearningCycleOutcome::ProceduralFailed(report) => {
                    cancellation = Some((report, before_materials));
                    break;
                }
                crate::MemoryLearningCycleOutcome::ProceduralReconciliation(page) => {
                    assert_eq!(page.job.attempt_count, 1);
                    assert!(!page.replayed);
                    assert!(page.job.checkpoint.is_some());
                }
                crate::MemoryLearningCycleOutcome::Blocked(report) => {
                    assert_eq!(
                        report.job.status,
                        crate::PostTurnGovernanceJobStatusV2::BlockedConfiguration
                    );
                    assert_eq!(report.reason, "governance_execution_binding_unavailable");
                    assert_eq!(
                        report
                            .job
                            .execution_block_authority
                            .as_ref()
                            .unwrap()
                            .typed_block_reason,
                        crate::PostTurnGovernanceExecutionBlockReasonV1::BindingUnavailable
                    );
                    assert_eq!(report.job.attempt_count, 0);
                }
                outcome => panic!(
                    "must commit exact reconciliation or cancel revoked feedback: {outcome:?}"
                ),
            }
        }
        let (report, before_materials) =
            cancellation.expect("bounded work must not starve cancelled feedback");
        drop(engine);
        assert_eq!(report.job.job_id, job_id);
        assert_eq!(report.job.status, ProceduralFeedbackJobStatusV1::Cancelled);
        assert_eq!(
            report.job.last_error_class,
            Some(ProceduralFeedbackErrorClassV1::AuthorityDenied)
        );
        assert!(
            report.job.next_attempt_at.is_none()
                && report.job.lease_owner.is_none()
                && report.job.receipt.is_none()
        );
        let verify = |platform: &StorePlatform| {
            let stored = platform
                .procedural_store()
                .read_job(&job_id)
                .unwrap()
                .unwrap();
            assert_eq!(stored, report.job);
            let index = platform
                .procedural_store()
                .read_scope_index(&stored.discovery_root_key)
                .unwrap()
                .unwrap();
            assert!(!index.active_jobs.iter().any(|entry| entry.job_id == job_id));
            assert!(index
                .recent_terminal_jobs
                .iter()
                .any(|entry| *entry == ProceduralFeedbackJobRefV2::from_job(&stored)));
            assert_eq!(
                platform
                    .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
                    .unwrap(),
                before_materials
            );
        };
        verify(&platform);
        let before_retry = image(&platform);
        assert!(memory
            .terminate_claimed_procedural_feedback_job(
                &report.job,
                "cancel-worker",
                ProceduralFeedbackErrorClassV1::AuthorityDenied
            )
            .is_err());
        assert_eq!(
            image(&platform),
            before_retry,
            "expired terminal lease cannot emit another state/event"
        );
        drop(memory);
        drop(governor);
        drop(platform);
        if backend != "memory" {
            let reopened = StorePlatform::open(config).unwrap();
            verify(&reopened);
        }
    }
}
