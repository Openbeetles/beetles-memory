#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

#[cfg(all(
    test,
    feature = "sqlite-store",
    feature = "nonproduction-replay-harness"
))]
mod continuity_capsule;

#[cfg(test)]
mod projection_budget_truncation_tests {
    use super::super::*;

    #[test]
    fn expression_and_derived_state_are_runtime_only_and_budget_atomic() {
        use bm_core::memory::{OuterVoice, SubjectExpressionDiscipline};
        let expression = SubjectExpressionDiscipline::compile(
            &OuterVoice {
                expression_mode: "expression-private-marker".into(),
                tone: "tone-private-marker".into(),
                pacing: "pacing-private-marker".into(),
                initiative: "initiative-private-marker".into(),
                boundary_style: "boundary-private-marker".into(),
                relational_response_style: "relation-private-marker".into(),
                updated_at: 1,
            },
            None,
        )
        .unwrap();
        let markers = expression.fields().map(|(_, value)| value.to_owned());
        let mut envelope = LLMRuntimeProjectionEnvelope {
            expression_guidance: Some(expression),
            protected_private_runtime_context: vec![RuntimeProjectionSourceBlock {
                source_id: "inner_conflict".into(),
                role: "protected_runtime_only".into(),
                content: "Certainty: forming\nUnresolved tension: private-derived-marker".into(),
                protected: true,
                shared_fact_surface_allowed: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(&envelope, 16000);
        let surfaces = build_projection_surface_set(&envelope);
        for marker in markers
            .iter()
            .map(String::as_str)
            .chain(["private-derived-marker"])
        {
            assert!(
                surfaces.prompt.contains(marker),
                "positive control: {marker}"
            );
            for safe in [
                &surfaces.ui_api,
                &surfaces.operator_raw,
                &surfaces.gateway_raw_audit,
                &surfaces.shared_fact_surface,
            ] {
                assert!(!safe.contains(marker), "safe surface leaked {marker}");
            }
        }
        let mut base = envelope.clone();
        base.expression_guidance = None;
        base.protected_private_runtime_context.clear();
        let baseline = render_llm_runtime_projection_envelope(&base);
        let tight =
            render_bounded_llm_runtime_projection_envelope(&envelope, baseline.chars().count());
        assert_eq!(tight, baseline);
        assert!(tight.contains("I do not yet have a grounded identity"));
        assert!(!tight.contains("private-marker"));
        assert!(!tight.contains("private-derived-marker"));
    }

    #[test]
    fn derived_subject_compiler_to_sdk_chain_preserves_only_authorized_semantics() {
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(test_host_profile()).unwrap(),
        )
        .unwrap();
        let runtime = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
            .scope(MemoryScope::new("local", "synthetic-chain").unwrap())
            .store(MemoryStoreHandle::from_platform(platform))
            .clock(Arc::new(FixedClock))
            .build()
            .unwrap();
        let request = MemoryProjectionRequest {
            binding: bm_core::memory::ProceduralProjectionBindingV1::Preview,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            user_query: "synthetic projection chain".into(),
            system_max_len: 16000,
            recent_messages_limit: 0,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: vec![],
            tool_registry_refs: vec![],
        };
        let lifecycle = runtime.start_lifecycle(
            RuntimeLifecycleOperation::Project,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        for selected in 0..3 {
            let mut context = runtime
                .load_projection_context(ProjectionContextInput {
                    checkpoint: None,
                    request: &request,
                    lifecycle: &lifecycle,
                    runtime_budget: &runtime.runtime_budget(),
                    operation_time: 42,
                    user_local_time: None,
                    host_environment: None,
                    subject_soul_selector: None,
                    subject_soul_read: None,
                    subject_working_continuity: None,
                    brief_episodic_pulses: None,
                })
                .unwrap();
            match selected {
                0 => {
                    context.felt_significance = Some(bm_core::memory::FeltSignificance {
                        significance_summary: "chain-private-marker".into(),
                        ..Default::default()
                    })
                }
                1 => {
                    context.temperament_continuity = Some(bm_core::memory::TemperamentContinuity {
                        stability_summary: "chain-private-marker".into(),
                        boundary_inertia: "chain-boundary-marker".into(),
                        ..Default::default()
                    })
                }
                _ => {
                    context.inner_conflict = Some(bm_core::memory::InnerConflict {
                        topic: "chain-private-marker".into(),
                        pull_a: "choice-a".into(),
                        pull_b: "choice-b".into(),
                        ..Default::default()
                    })
                }
            }
            context.outer_voice = Some(bm_core::memory::OuterVoice {
                tone: "chain-expression-marker".into(),
                ..Default::default()
            });
            for private in [false, true] {
                let projection =
                    compile_inhabited_subject_projection(InhabitedSubjectProjectionInput {
                        context: &context,
                        perception_capabilities: &[],
                        mounted_subject_id: "agent:agent-main",
                        now_secs: 42,
                        platform: "synthetic",
                        device_identity: "agent-main",
                        channel: "local",
                        chat_id: "synthetic-chain",
                        pressure: PressureLevel::Normal,
                        render_budget_chars: 16000,
                        runtime_private_context_allowed: private,
                        foreground_disclosure_allowed: false,
                        user_query: "synthetic projection chain",
                    });
                let mut envelope = build_llm_runtime_projection_envelope(
                    "chain".into(),
                    &context,
                    "synthetic",
                    None,
                    &projection,
                    16000,
                );
                let surfaces = build_projection_surface_set(&envelope);
                assert_eq!(surfaces.prompt.contains("chain-private-marker"), private);
                assert!(surfaces.prompt.contains("chain-expression-marker"));
                for safe in [
                    &surfaces.ui_api,
                    &surfaces.operator_raw,
                    &surfaces.gateway_raw_audit,
                    &surfaces.shared_fact_surface,
                ] {
                    assert!(!safe.contains("chain-private-marker"));
                    assert!(!safe.contains("chain-boundary-marker"));
                    assert!(!safe.contains("chain-expression-marker"));
                }
                let mut base = envelope.clone();
                base.expression_guidance = None;
                base.protected_private_runtime_context.clear();
                let baseline = render_llm_runtime_projection_envelope(&base);
                envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(
                    &envelope,
                    baseline.chars().count(),
                );
                assert_eq!(envelope.rendered_block, baseline);
                assert!(!envelope.rendered_block.contains("chain-private-marker"));
                assert_eq!(
                    runtime_projection_section_chars(
                        &envelope,
                        "protected_private_runtime_context"
                    ),
                    0
                );
                assert_eq!(
                    runtime_projection_section_chars(&envelope, "expression_guidance"),
                    0
                );
            }
            // A meaningful temperament with no matching fields cannot borrow identity/boundary.
            context.felt_significance = None;
            context.inner_conflict = None;
            context.temperament_continuity = Some(bm_core::memory::TemperamentContinuity {
                explanation_habit: "only-explanation-habit".into(),
                ..Default::default()
            });
            context.self_authored_core = Some(bm_core::memory::SelfAuthoredCore {
                identity_anchor: "constitutional-identity".into(),
                self_preservation_doctrine: "constitutional-boundary".into(),
                ..Default::default()
            });
            context.relationship_constitution =
                Some(bm_core::memory::RelationshipConstitution::default());
            let projection =
                compile_inhabited_subject_projection(InhabitedSubjectProjectionInput {
                    context: &context,
                    perception_capabilities: &[],
                    mounted_subject_id: "agent:agent-main",
                    now_secs: 42,
                    platform: "synthetic",
                    device_identity: "agent-main",
                    channel: "local",
                    chat_id: "synthetic-chain",
                    pressure: PressureLevel::Normal,
                    render_budget_chars: 16000,
                    runtime_private_context_allowed: true,
                    foreground_disclosure_allowed: false,
                    user_query: "continue",
                });
            assert!(projection
                .soul_private_runtime_context
                .iter()
                .all(|item| item.source_id != "temperament_continuity"));
        }
    }

    struct FixedClock;

    impl MemoryClock for FixedClock {
        fn now_secs(&self) -> u64 {
            1_800_000_000
        }
    }

    #[test]
    fn unicode_projection_truncation_respects_character_budget() {
        assert_eq!(truncate_to_char_count("A记忆B", 3), "A记忆");
    }

    #[test]
    fn projection_audit_uses_explicit_conversation_not_host_chat() {
        let profile = test_host_profile();
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(profile).unwrap(),
        )
        .unwrap();
        let runtime = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
            .scope(
                MemoryScope::new("local", "host-chat")
                    .unwrap()
                    .with_conversation_id("stable-conversation")
                    .unwrap(),
            )
            .store(MemoryStoreHandle::from_platform(platform))
            .clock(Arc::new(FixedClock))
            .build()
            .unwrap();
        let request = MemoryProjectionRequest {
            binding: bm_core::memory::ProceduralProjectionBindingV1::Preview,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            user_query: "scope identity".into(),
            system_max_len: 2048,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: vec![],
            tool_registry_refs: vec![],
        };
        let lifecycle = runtime.start_lifecycle(
            RuntimeLifecycleOperation::Project,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let budget = runtime.runtime_budget();
        let context = runtime
            .load_projection_context(ProjectionContextInput {
                checkpoint: None,
                request: &request,
                lifecycle: &lifecycle,
                runtime_budget: &budget,
                operation_time: runtime.config.clock.now_secs(),
                user_local_time: None,
                host_environment: None,
                subject_soul_selector: None,
                subject_soul_read: None,
                subject_working_continuity: None,
                brief_episodic_pulses: None,
            })
            .unwrap();
        let audit = build_projection_audit(ProjectionAuditInput {
            runtime: &runtime,
            context: &context,
            lifecycle: &lifecycle,
            render_budget_chars: 2048,
            system_memory_chars: 0,
            injected: false,
            runtime_projection: &LLMRuntimeProjectionEnvelope::default(),
            recall_delivery_report: &MemoryRecallDeliveryReport::default(),
            agent_skill_audit: AgentSkillProjectionAudit::empty(),
            agent_tool_audit: AgentToolProjectionAudit::default(),
        });
        assert_eq!(audit.scope.chat_id, "host-chat");
        assert_eq!(
            audit.conversation_id.as_deref(),
            Some("stable-conversation")
        );
    }

    #[test]
    fn governed_long_term_reads_filter_the_full_source_before_limits() {
        let profile = test_host_profile();
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(profile).expect("store config"),
        )
        .expect("store");
        let runtime = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
            .scope(MemoryScope::new("local", "chat-a").expect("scope"))
            .store(MemoryStoreHandle::from_platform(platform.clone()))
            .clock(Arc::new(FixedClock))
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .audit_sink(Arc::new(NoopMemoryAuditSink))
            .build()
            .expect("runtime");
        let visible_topic = "governed_scan_visible_after_96";
        runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![LongTermMemoryDraft {
                        kind: LongTermMemoryKind::Project,
                        topic: visible_topic.to_string(),
                        content: "governed scan sentinel remains visible after 96 hidden records"
                            .to_string(),
                        keywords: vec!["governed".to_string(), "scan".to_string()],
                        privacy: MemoryPrivacyClass::SharedWithSubject,
                        source_chat_id: Some("chat-a".to_string()),
                        source_type: None,
                        source_scope: None,
                        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                        provenance: LongTermMemoryProvenance::new(
                            MemoryEvidenceAuthority::ProgramMemoryCanonical,
                        ),
                        confidence: None,
                        freshness: None,
                        stale_hint: None,
                        supporting_citations: vec![
                            "external_eval:governed-scan-visible".to_string()
                        ],
                        canonical_entities: Vec::new(),
                        evidence_count: Some(1),
                        observed_at: Some(1_800_000_000),
                        source_revision: Some(1),
                        governed_evidence_refs: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed governed visible record");
        let mut hidden = (0..120).map(|index| LongTermMemoryDraft {
            kind: LongTermMemoryKind::Fact,
            topic: format!("governed_scan_hidden_{index}"),
            content: format!(
                "governed scan sentinel hidden private record {index} must be filtered"
            ),
            keywords: vec!["governed".to_string(), "scan".to_string()],
            privacy: MemoryPrivacyClass::SoulPrivate,
            source_chat_id: Some("chat-a".to_string()),
            source_type: None,
            source_scope: None,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ArchiveEvidence),
            confidence: None,
            freshness: None,
            stale_hint: None,
            supporting_citations: vec![format!("archive:/private/{index}#turn=1")],
            canonical_entities: Vec::new(),
            evidence_count: Some(1),
            observed_at: Some(1_900_000_000 + index),
            source_revision: Some(1),
            governed_evidence_refs: Vec::new(),
        });
        runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![hidden.next().unwrap()],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed hidden source prefix");
        // Keep a real facet for both privacy classes. Exercise read-side
        // truncation independently of the in-memory transaction staging cap.
        let mut entries = runtime
            .config
            .long_term_memory_read_store
            .list(usize::MAX)
            .unwrap();
        assert_eq!(entries.len(), 2);
        entries.sort_by_key(|entry| entry.topic != visible_topic);
        let visible = entries.remove(0);
        entries.extend(hidden.map(|draft| {
            let LongTermMemoryEntryPlan::Created(entry) =
                plan_long_term_memory_upsert(None, &draft, FixedClock.now_secs(), None)
            else {
                panic!("private fixture must be a valid new fact");
            };
            entry
        }));
        entries.push(visible);
        let inner = long_term_sources::LongTermInspectionSnapshot {
            entries,
            operation_time: FixedClock.now_secs(),
        };
        let raw = inner.list(usize::MAX).expect("unfiltered source");
        assert_eq!(raw.len(), 121);
        assert!(raw[..120]
            .iter()
            .all(|entry| entry.privacy == MemoryPrivacyClass::SoulPrivate));
        assert_eq!(raw[120].topic, visible_topic);
        let view = GovernedLongTermMemoryReadView {
            runtime: &runtime,
            inner: &inner,
            facet_store: runtime.config.store_platform.as_ref(),
        };

        assert_eq!(view.count().expect("governed count"), 1);
        assert_eq!(view.list(1).expect("governed list")[0].topic, visible_topic);
        assert_eq!(
            view.recall("governed scan sentinel", Some("chat-a"), 1)
                .expect("governed recall")[0]
                .topic,
            visible_topic
        );
        assert_eq!(
            view.query(&LongTermMemoryQuery {
                kind: Some(LongTermMemoryKind::Project),
                limit: 1,
                ..LongTermMemoryQuery::default()
            })
            .expect("governed query")[0]
                .topic,
            visible_topic
        );
    }

    #[test]
    fn projection_delivery_digest_rejects_a_tampered_deterministic_render() {
        let envelope = LLMRuntimeProjectionEnvelope {
            projection_id: "projection-tamper-test".to_string(),
            ..LLMRuntimeProjectionEnvelope::default()
        };
        let deterministic = render_bounded_llm_runtime_projection_envelope(&envelope, 4096);
        let manifest = build_projection_delivery_digest_manifest(
            &envelope,
            &MemoryRecallDeliveryReport::default(),
            &[],
            &format!("{deterministic}\ntampered-render"),
            4096,
        );

        assert!(!manifest.exact_render_match);
        assert!(manifest.candidate_receipts.is_empty());
        assert!(manifest
            .integrity_failures
            .contains(&"projection_deterministic_render_mismatch".to_string()));
    }

    #[test]
    fn procedural_projection_digest_block_requires_exact_opaque_binding() {
        let candidate_ref = "runtime_skill_projection_candidate:sha256:\
            0000000000000000000000000000000000000000000000000000000000000000"
            .replace(char::is_whitespace, "");
        let content = "Procedure title\nProcedure summary\n1. exact step";
        let valid = RuntimeProjectionSourceBlock {
            owner_ref: None,
            source_id: candidate_ref.clone(),
            role: "governed_procedural_memory".to_string(),
            content: content.to_string(),
            evidence_refs: vec![candidate_ref.clone()],
            protected: false,
            shared_fact_surface_allowed: false,
        };
        assert!(runtime_skill_projection_block_matches(
            &valid,
            &candidate_ref,
            content
        ));
        let mut envelope = LLMRuntimeProjectionEnvelope::default();
        envelope.procedural_evidence.push(valid.clone());
        let (rendered, spans) = render_llm_runtime_projection_envelope_with_spans(&envelope);
        assert!(projection_visible_source_span(&rendered, &spans, &valid).is_some());
        assert!(projection_visible_source_span("", &spans, &valid).is_none());
        envelope.procedural_evidence.push(valid.clone());
        let (duplicate_rendered, duplicate_spans) =
            render_llm_runtime_projection_envelope_with_spans(&envelope);
        assert!(
            projection_visible_source_span(&duplicate_rendered, &duplicate_spans, &valid).is_none()
        );

        let mut forged = valid.clone();
        forged.source_id.push_str("-forged");
        assert!(!runtime_skill_projection_block_matches(
            &forged,
            &candidate_ref,
            content
        ));
        forged = valid.clone();
        forged.owner_ref = Some(GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::RuntimeSkill,
            "raw-owner-must-not-enter-envelope",
        ));
        assert!(!runtime_skill_projection_block_matches(
            &forged,
            &candidate_ref,
            content
        ));
        for mutate in [
            |block: &mut RuntimeProjectionSourceBlock| block.role.push_str("-forged"),
            |block: &mut RuntimeProjectionSourceBlock| block.content.push_str("-forged"),
            |block: &mut RuntimeProjectionSourceBlock| block.evidence_refs.clear(),
            |block: &mut RuntimeProjectionSourceBlock| block.protected = true,
            |block: &mut RuntimeProjectionSourceBlock| block.shared_fact_surface_allowed = true,
        ] {
            let mut forged = valid.clone();
            mutate(&mut forged);
            assert!(!runtime_skill_projection_block_matches(
                &forged,
                &candidate_ref,
                content
            ));
        }
    }

    #[test]
    fn projection_delivery_digest_rejects_source_blocks_without_exact_delivery_items() {
        let procedural_candidate_ref = "runtime_skill_projection_candidate:sha256:\
            1111111111111111111111111111111111111111111111111111111111111111"
            .replace(char::is_whitespace, "");
        let mut envelope = LLMRuntimeProjectionEnvelope {
            projection_id: "projection-reverse-binding-test".to_string(),
            governed_memory_evidence: vec![RuntimeProjectionSourceBlock {
                owner_ref: Some(GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::LongTerm,
                    "missing-long-term-delivery-owner",
                )),
                source_id: "missing-long-term-delivery-candidate".to_string(),
                role: "recall_evidence_capsule".to_string(),
                content: "missing long-term delivery capsule".to_string(),
                evidence_refs: vec!["evidence:missing-long-term-delivery".to_string()],
                protected: false,
                shared_fact_surface_allowed: false,
            }],
            procedural_evidence: vec![RuntimeProjectionSourceBlock {
                owner_ref: None,
                source_id: procedural_candidate_ref.clone(),
                role: "governed_procedural_memory".to_string(),
                content: "missing procedural delivery item".to_string(),
                evidence_refs: vec![procedural_candidate_ref.clone()],
                protected: false,
                shared_fact_surface_allowed: false,
            }],
            ..LLMRuntimeProjectionEnvelope::default()
        };
        let deterministic = render_bounded_llm_runtime_projection_envelope(&envelope, 4096);
        envelope.rendered_block = deterministic.clone();
        let manifest = build_projection_delivery_digest_manifest(
            &envelope,
            &MemoryRecallDeliveryReport::default(),
            &[],
            &deterministic,
            4096,
        );

        assert!(manifest.exact_render_match);
        assert!(manifest.integrity_failures.contains(
            &"projection_rendered_capsule_cardinality:missing-long-term-delivery-candidate:0"
                .to_string()
        ));
        assert!(manifest.integrity_failures.contains(&format!(
            "projection_procedural_item_cardinality:{procedural_candidate_ref}:0"
        )));
        assert!(manifest.candidate_receipts.is_empty());
        assert!(manifest.procedural_candidate_receipts.is_empty());
    }

    #[test]
    fn production_recall_closure_requires_a_private_temporal_session_binding() {
        let current = crate::MemoryRecallTemporalOperation::Current;
        let manifest = ValidatedRecallManifestClosure;
        let exact_read_set = || RecallReadSetClosureEvidence {
            read_set_exact: true,
        };
        assert!(RecallImmutableSessionBinding::new(
            current,
            StoreReadReceipt::default(),
            exact_read_set(),
            1,
            1,
            &manifest,
        )
        .is_err());
        assert!(RecallImmutableSessionBinding::new(
            current,
            StoreReadReceipt {
                state_digest: "a".repeat(64),
                json_doc_count: 2,
                blob_count: 1,
                entry_count: 2,
                ..StoreReadReceipt::default()
            },
            exact_read_set(),
            1,
            1,
            &manifest,
        )
        .is_err());

        let binding = RecallImmutableSessionBinding::new(
            current,
            StoreReadReceipt {
                state_digest: "b".repeat(64),
                json_doc_count: 2,
                blob_count: 1,
                entry_count: 3,
                ..StoreReadReceipt::default()
            },
            exact_read_set(),
            1,
            1,
            &manifest,
        )
        .expect("valid private immutable-session binding");
        binding.validate_for(current).expect("current binding");
        assert!(binding
            .validate_for(crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time: 1 })
            .is_err());
        assert!(RecallImmutableSessionBinding::new(
            current,
            StoreReadReceipt {
                state_digest: "c".repeat(64),
                entry_count: 0,
                ..StoreReadReceipt::default()
            },
            RecallReadSetClosureEvidence {
                read_set_exact: false,
            },
            1,
            1,
            &manifest,
        )
        .is_err());
    }

    #[test]
    fn pure_facet_rebuild_advances_only_facet_revision() {
        let profile = test_host_profile();
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(profile).expect("store config"),
        )
        .expect("store");
        let runtime = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
            .scope(MemoryScope::new("local", "chat-a").expect("scope"))
            .store(MemoryStoreHandle::from_platform(platform.clone()))
            .clock(Arc::new(FixedClock))
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .audit_sink(Arc::new(NoopMemoryAuditSink))
            .build()
            .expect("runtime");
        runtime
            .commit_transcript(crate::MemoryTranscriptCommitRequest {
                turn: CanonicalTurnDelta {
                    turn_id: "facet-rebuild".into(),
                    conversation: bm_core::memory::ConversationScope {
                        channel: "local".into(),
                        chat_id: "chat-a".into(),
                        conversation_id: Some("chat-a".into()),
                    },
                    subject: runtime.subject_id().into(),
                    delivery_status: bm_core::memory::MemoryTurnDeliveryStatus::UserOnly,
                    source: bm_core::memory::MemoryTurnSource {
                        ingress: IngressKind::User,
                        channel: "local".into(),
                        provider: None,
                        protocol: bm_core::memory::MemoryTurnProtocol::Native,
                        endpoint: None,
                        model_alias: None,
                        model_resolved: None,
                        request_id: None,
                        client_conversation_hint: None,
                    },
                    actor: None,
                    input_messages: vec![TranscriptInputMessage::user(
                        "synthetic rebuild evidence",
                    )],
                    assistant_messages: Vec::new(),
                    tool_observations: Vec::new(),
                    external_content_used: false,
                    candidate_ids: Vec::new(),
                },
                host_refs: Vec::new(),
            })
            .unwrap();
        let source_citation = format!(
            "transcript:{}/local/chat-a#turn=facet-rebuild",
            runtime.memory_space_id()
        );
        runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![LongTermMemoryDraft {
                        kind: LongTermMemoryKind::Project,
                        topic: "facet_rebuild_owner".to_string(),
                        content: "A pure facet rebuild must not mutate the owner version."
                            .to_string(),
                        keywords: vec!["facet".to_string(), "rebuild".to_string()],
                        privacy: MemoryPrivacyClass::SharedWithSubject,
                        source_chat_id: Some("chat-a".to_string()),
                        source_type: None,
                        source_scope: None,
                        subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                            runtime.subject_id().to_owned(),
                        ]),
                        provenance: LongTermMemoryProvenance::new(
                            MemoryEvidenceAuthority::ProgramMemoryCanonical,
                        ),
                        confidence: None,
                        freshness: None,
                        stale_hint: None,
                        supporting_citations: vec![source_citation.clone()],
                        canonical_entities: Vec::new(),
                        evidence_count: Some(1),
                        observed_at: Some(1_800_000_000),
                        source_revision: Some(1),
                        governed_evidence_refs: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed owner");
        let owner = runtime
            .config
            .long_term_memory_read_store
            .clone()
            .list(20)
            .expect("owner list")
            .into_iter()
            .find(|entry| entry.topic == "facet_rebuild_owner")
            .expect("owner");
        let read_facet = || {
            let owner_ref =
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner.id.clone());
            let facet_owner_key = scoped_memory_facet_owner_storage_key(
                &runtime.config.memory_space_id,
                &runtime.config.memory_space_id,
                &owner_ref,
            )
            .expect("facet owner key");
            platform
                .read_json_docs_by_keys(MEMORY_FACET_INDEX_NAMESPACE, &[facet_owner_key])
                .expect("facet docs")
                .into_iter()
                .next()
                .map(|doc| {
                    serde_json::from_value::<MemoryFacetIndexDoc>(doc.value)
                        .expect("facet index doc")
                })
                .expect("facet index")
        };
        assert!(!read_facet().canonical_evidence_refs.is_empty());
        runtime
            .request_transcript_lifecycle(crate::MemoryTranscriptLifecycleRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: "local".into(),
                conversation_id: "chat-a".into(),
                turn_id: Some("facet-rebuild".into()),
                transition: crate::TranscriptLifecycleTransition::Mask,
                reason: "synthetic reindex after withdrawal".into(),
            })
            .unwrap();
        assert!(read_facet().canonical_evidence_refs.is_empty());
        let before = read_facet();
        let mutations = runtime
            .plan_governed_owner_facet_index_changes(
                BTreeMap::from([(
                    GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        owner.id.clone(),
                    ),
                    Some(Box::new(runtime.long_term_facet_index_doc(&owner).unwrap())),
                )]),
                runtime.memory_space_id(),
            )
            .expect("facet rebuild plan");
        runtime
            .commit_memory_mutation_batch("test.pure_facet_rebuild", mutations)
            .expect("facet rebuild commit");
        let after = read_facet();

        assert!(after.canonical_evidence_refs.is_empty());
        assert_eq!(after.owner_revision, before.owner_revision);
        assert_eq!(after.owner_revision, owner.owner_revision);
        assert_eq!(after.facet_index_revision, before.facet_index_revision + 1);
        assert_eq!(
            runtime
                .config
                .long_term_memory_read_store
                .get(&owner.id)
                .expect("owner read")
                .expect("owner exists")
                .owner_revision,
            owner.owner_revision
        );
    }
}

#[cfg(test)]
mod concurrent_memory_plan_tests {
    use super::super::*;
    use bm_core::memory::{
        MemoryGovernancePolicyMutation, MemoryGovernanceSelector,
        MemoryGovernanceSuppressionDuration,
    };

    struct FixedClock;

    impl MemoryClock for FixedClock {
        fn now_secs(&self) -> u64 {
            1_900_000_000
        }
    }

    fn runtime(platform: StorePlatform) -> MemoryRuntime {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("concurrent-agent", "owner-default").expect("identity"))
            .scope(MemoryScope::new("local", "chat-a").expect("scope"))
            .store(MemoryStoreHandle::from_platform(platform))
            .clock(Arc::new(FixedClock))
            .build()
            .expect("runtime")
    }

    fn draft(content: &str) -> LongTermMemoryDraft {
        LongTermMemoryDraft {
            kind: LongTermMemoryKind::Project,
            topic: "concurrent_owner".to_string(),
            content: content.to_string(),
            keywords: vec!["concurrent".to_string(), "owner".to_string()],
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some("chat-a".to_string()),
            source_type: None,
            source_scope: None,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: LongTermMemoryProvenance::new(
                MemoryEvidenceAuthority::ProgramMemoryCanonical,
            ),
            confidence: None,
            freshness: None,
            stale_hint: None,
            supporting_citations: vec!["turn:concurrent-owner".to_string()],
            canonical_entities: Vec::new(),
            evidence_count: Some(1),
            observed_at: Some(1_900_000_000),
            source_revision: Some(1),
            governed_evidence_refs: Vec::new(),
        }
    }

    #[test]
    fn stale_owner_facet_plan_is_rejected_without_partial_delta() {
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(test_host_profile())
                .expect("store config"),
        )
        .expect("store");
        let first = runtime(platform.clone());
        let second = runtime(platform.clone());
        first
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![draft("initial owner")],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed owner");
        let owner_id = first
            .config
            .long_term_memory_read_store
            .list(8)
            .expect("owners")[0]
            .id
            .clone();
        let request = |content: &str| CoreLongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Correct {
                target: bm_core::memory::MemoryLongTermTarget::RecordId(owner_id.clone()),
                replacement: draft(content),
            },
            reason: "concurrent correction".to_string(),
            dry_run: false,
            factual_owner_id: first.config.memory_space_id.clone(),
            actor_subject_id: Some(first.config.scoped_runtime.actor_subject_id.clone()),
            memory_space_id: Some(first.config.memory_space_id.clone()),
            now_secs: 1_900_000_001,
        };
        let (_, first_plan) = first
            .plan_long_term_control_mutation(request("first winner"))
            .expect("first plan");
        let (_, stale_plan) = second
            .plan_long_term_control_mutation(request("stale loser"))
            .expect("stale plan");

        let commit_control =
            |runtime: &MemoryRuntime, operation: &'static str, plan: MemoryStoreMutationPlan| {
                let authority = LongTermControlAuthorization::issue(
                    runtime.memory_space_id(),
                    &runtime.config.scoped_runtime.actor_subject_id,
                    &plan.mutations,
                )?;
                let lifecycle = runtime.start_lifecycle(
                    RuntimeLifecycleOperation::Maintain,
                    RuntimeLifecycleTrigger::SdkCall,
                    RuntimeLifecycleModeInput::default(),
                );
                runtime.commit_memory_write_transaction_with_graph_repair_authority_and_scope(
                    MemoryWriteTransactionCommit {
                        lifecycle,
                        operation,
                        lifecycle_kind: RuntimeLifecycleEventKind::OperatorAction,
                        lifecycle_effect: RuntimeLifecycleEffect::RecordOperatorAction,
                        changed: true,
                        summary: "synthetic concurrent correction".into(),
                        extra_payload: &[],
                        plan,
                        changed_count: 1,
                    },
                    None,
                    None,
                    None,
                    Some(authority),
                )
            };
        commit_control(&first, "test.concurrent.first", first_plan).expect("first commit");
        let event_count = platform.read_events().expect("events").len();
        let error = commit_control(&second, "test.concurrent.stale", stale_plan)
            .expect_err("stale plan must fail closed");

        assert_eq!(
            error.stage(),
            "memory_write_transaction_precondition_failed"
        );
        assert_eq!(platform.read_events().expect("events").len(), event_count);
        let owner = first
            .config
            .long_term_memory_read_store
            .get(&owner_id)
            .expect("owner read")
            .expect("owner");
        assert_eq!(owner.content, "first winner");
        assert_eq!(owner.owner_revision, 2);
    }

    #[test]
    fn shared_posting_conflict_requires_complete_replan_before_both_owners_exist() {
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(test_host_profile())
                .expect("store config"),
        )
        .expect("store");
        let first = runtime(platform.clone());
        let second = runtime(platform.clone());
        let extraction = |topic: &str, content: &str| {
            let mut entry = draft(content);
            entry.topic = topic.to_string();
            entry.keywords = vec!["shared-posting".to_string()];
            entry.supporting_citations = vec![format!("turn:{topic}")];
            ParsedLongTermMemoryExtraction {
                upserts: vec![entry],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            }
        };
        let plan = |runtime: &MemoryRuntime, topic: &str, content: &str| {
            let plan = runtime
                .plan_long_term_extraction_transaction(&extraction(topic, content), 1_900_000_000)
                .expect("extraction plan");
            MemoryStoreMutationPlan {
                mutations: plan.mutations,
                preconditions: plan.preconditions,
                blob_preconditions: Vec::new(),
            }
        };
        let first_plan = plan(&first, "owner_a", "first owner");
        let stale_second_plan = plan(&second, "owner_b", "second owner");

        first
            .commit_memory_mutation_batch("test.concurrent.posting.first", first_plan)
            .expect("first posting commit");
        let error = second
            .commit_memory_mutation_batch("test.concurrent.posting.stale", stale_second_plan)
            .expect_err("stale shared posting plan must fail");
        assert_eq!(
            error.stage(),
            "memory_write_transaction_precondition_failed"
        );

        let replanned_second = plan(&second, "owner_b", "second owner");
        second
            .commit_memory_mutation_batch("test.concurrent.posting.replanned", replanned_second)
            .expect("replanned posting commit");

        assert_eq!(first.config.long_term_memory_read_store.count().unwrap(), 2);
        let owner_ids = first
            .config
            .long_term_memory_read_store
            .list(8)
            .expect("owners")
            .into_iter()
            .map(|entry| entry.id)
            .collect::<BTreeSet<_>>();
        let shared_memberships = platform
            .read_json_namespace(MEMORY_FACET_POSTING_NAMESPACE)
            .expect("postings")
            .into_iter()
            .filter_map(|doc| serde_json::from_value::<MemoryFacetPostingDoc>(doc.value).ok())
            .map(|posting| {
                posting
                    .owner_versions
                    .into_iter()
                    .filter_map(|membership| {
                        (membership.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm)
                            .then_some(membership.owner_ref.owner_id)
                    })
                    .collect::<BTreeSet<_>>()
            })
            .find(|memberships| memberships == &owner_ids)
            .expect("shared posting keeps both owner memberships");
        assert_eq!(shared_memberships, owner_ids);
    }

    #[test]
    fn stale_governance_policy_plan_is_rejected_without_overwrite() {
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(test_host_profile())
                .expect("store config"),
        )
        .expect("store");
        let first = runtime(platform.clone());
        let second = runtime(platform.clone());
        let operation = || MemoryGovernancePolicyMutation::Suppress {
            selector: MemoryGovernanceSelector {
                memory_space_id: Some(first.config.memory_space_id.clone()),
                subject_id: Some(first.config.scoped_runtime.mounted_subject_id.clone()),
                kind: Some(LongTermMemoryKind::Preference),
                topic_pattern: Some("concurrent-policy-*".to_string()),
                source_chat_id: None,
                source_scope: None,
            },
            duration: MemoryGovernanceSuppressionDuration::UntilManualResume,
        };
        let (first_report, first_plan) = first
            .plan_memory_governance_policy_mutation(
                operation(),
                &first
                    .memory_mutation_execution_context(
                        "first-policy".into(),
                        MemoryMutationOperationKind::LongTermControl {
                            operation: LongTermControlOperation::PolicySuppress,
                        },
                        &operation(),
                    )
                    .unwrap()
                    .identity,
                "first policy".to_string(),
                false,
                1_900_000_001,
            )
            .expect("first policy plan");
        let (_, stale_plan) = second
            .plan_memory_governance_policy_mutation(
                operation(),
                &second
                    .memory_mutation_execution_context(
                        "second-policy".into(),
                        MemoryMutationOperationKind::LongTermControl {
                            operation: LongTermControlOperation::PolicySuppress,
                        },
                        &operation(),
                    )
                    .unwrap()
                    .identity,
                "stale policy".to_string(),
                false,
                1_900_000_001,
            )
            .expect("stale policy plan");

        first
            .commit_memory_mutation_batch("test.concurrent.policy.first", first_plan)
            .expect("first policy commit");
        let events_after_first = platform.read_events().expect("events").len();
        let error = second
            .commit_memory_mutation_batch("test.concurrent.policy.stale", stale_plan)
            .expect_err("stale policy plan must fail closed");

        let Error::Storage {
            source: Some(source),
            stage: "memory_write_transaction_commit_failed",
        } = &error
        else {
            panic!("unexpected duplicate policy rejection: {error:?}");
        };
        let cause = source.downcast_ref::<Error>().expect("typed Store cause");
        assert!(
            matches!(
                cause,
                Error::Conflict {
                    stage: "long_term_policy_duplicate",
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(
            platform.read_events().expect("events").len(),
            events_after_first
        );
        let policies = first
            .config
            .long_term_memory_control_store
            .list_long_term_governance_policies(8)
            .expect("policies");
        assert_eq!(policies.len(), 1);
        assert_eq!(
            policies[0].policy_id,
            first_report.policy_id.expect("policy id")
        );
        assert_eq!(policies[0].reason, "first policy");
        let removal = MemoryGovernancePolicyMutation::RemoveSuppression {
            target: bm_core::memory::MemoryGovernancePolicyRef {
                policy_id: policies[0].policy_id.clone(),
                policy_revision: policies[0].policy_revision,
            },
        };
        let identity = second
            .memory_mutation_execution_context(
                "stale-exact-removal".into(),
                MemoryMutationOperationKind::LongTermControl {
                    operation: LongTermControlOperation::PolicyRemoveSuppression,
                },
                &removal,
            )
            .unwrap()
            .identity;
        let (_, stale_removal) = second
            .plan_memory_governance_policy_mutation(
                removal,
                &identity,
                "remove old revision".into(),
                false,
                1_900_000_002,
            )
            .unwrap();
        first
            .mutate_memory_governance_policy(
                "update-existing-policy",
                MemoryLongTermPolicyRequest {
                    operation: operation(),
                    reason: "updated policy".into(),
                    dry_run: false,
                    mode_input: Default::default(),
                },
            )
            .unwrap();
        let updated = first
            .config
            .long_term_memory_control_store
            .list_long_term_governance_policies(8)
            .unwrap();
        assert_eq!(updated[0].policy_id, policies[0].policy_id);
        assert_eq!(updated[0].policy_revision, policies[0].policy_revision + 1);
        let image = || {
            (
                crate::store_internal::schema::store_json_namespaces()
                    .map(|namespace| (namespace, platform.read_json_namespace(namespace).unwrap()))
                    .collect::<Vec<_>>(),
                platform.read_events().unwrap(),
            )
        };
        let snapshot = image();
        let error = second
            .commit_memory_mutation_batch("test.concurrent.policy.exact-removal", stale_removal)
            .expect_err("stale exact-revision removal must fail CAS");
        assert_eq!(
            error.stage(),
            "memory_write_transaction_precondition_failed",
            "{error:?}"
        );
        assert_eq!(
            image(),
            snapshot,
            "stale removal must leave policy, audit, receipt and events unchanged"
        );
    }
}

#[cfg(test)]
mod user_local_time_render_tests {
    use super::super::*;

    #[test]
    fn insufficient_clock_budget_preserves_other_projection_content() {
        let without = LLMRuntimeProjectionEnvelope::default();
        let mut with = without.clone();
        with.user_local_time =
            Some(crate::UserLocalTimeContext::new(1_793_254_440, 28_800, "Asia/Shanghai").unwrap());
        let complete = render_llm_runtime_projection_envelope(&with);
        let complete_len = complete.chars().count();
        let base_len = render_bounded_llm_runtime_projection_envelope(&without, 4096)
            .chars()
            .count();
        assert!(complete_len > base_len);
        for budget in base_len..complete_len {
            let rendered = render_bounded_llm_runtime_projection_envelope(&with, budget);
            assert_eq!(
                rendered,
                render_bounded_llm_runtime_projection_envelope(&without, budget)
            );
            assert!(!rendered.is_empty());
            assert!(!rendered.contains("14:14"));
        }
        assert!(complete.contains("14:14:00 UTC+08:00 [Asia/Shanghai]"));
        assert_eq!(
            render_bounded_llm_runtime_projection_envelope(&with, complete_len),
            complete
        );
    }

    #[test]
    fn missing_clock_omits_entire_field_and_placeholder() {
        let rendered = render_bounded_llm_runtime_projection_envelope(
            &LLMRuntimeProjectionEnvelope::default(),
            4096,
        );
        assert!(rendered.contains("I do not yet have a grounded identity"));
        assert!(!rendered.contains("User device local time"));
        assert!(!rendered.contains("time zone: unavailable"));
    }
}
