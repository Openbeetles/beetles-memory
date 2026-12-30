use super::*;

#[test]
fn nv05_item_delete_raw_withdraws_fact_soul_and_perception_while_preserving_skills() {
    let space = "space:nv05a";
    let subject = "subject:nv05a";
    let (platform, access) = open_bound_platform(space, subject);
    let now = current_unix_secs().max(1_700_000_000);
    let rt_budget = platform.current_runtime_budget(now);
    let tx_budget = rt_budget.transcript_governance_budget.clone();
    let key = ConversationKey::new(space, "cli", "conv-nv05a").unwrap();

    // 1. Prepare selection authority so we can sign a real SoulTurnSourceAdmissionV1 receipt.
    platform
        .procedural_store()
        .prepare_procedural_selection_authority(space, now, &rt_budget)
        .unwrap();
    let sel_auth: ProceduralSelectionAuthority = platform
        .storage()
        .with_snapshot(|snap| {
            let rows = snap.list_json_prefix(PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE, "")?;
            Ok(serde_json::from_value(rows[0].1.clone()).unwrap())
        })
        .unwrap();

    // 2. Append a settled turn with TWO user messages (msg-1, msg-2) + assistant reply + visual use
    //    + signed Soul source admission receipt.
    let soul_owner = SubjectSoulOwnerV1 {
        memory_space_id: space.to_string(),
        subject_id: subject.to_string(),
        soul_id: "soul:nv05a".to_string(),
    };
    let episode_src = PerceptionEpisodeSourceRef {
        memory_space_id: space.to_string(),
        subject_id: subject.to_string(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-1".to_string(),
            device_id: Some("cam-0".to_string()),
            source_id: "src-nv05a".to_string(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "ep-nv05a-1".to_string(),
        content_digest: sha("ep-nv05a-1"),
    };
    let ep_key = perception_episode_storage_key(
        &episode_src.memory_space_id,
        &episode_src.subject_id,
        &episode_src.source,
        &episode_src.episode_id,
    )
    .unwrap();

    let u1 = TranscriptInputMessage::user("my favorite fruit is mango").with_observed_at(now);
    let u2 = TranscriptInputMessage::user("my favorite tea is oolong").with_observed_at(now + 1);
    let a1 = TranscriptInputMessage::assistant("noted both preferences").with_observed_at(now + 2);

    let delta = CanonicalTurnDelta {
        turn_id: "turn-1".to_string(),
        conversation: ConversationScope {
            channel: "cli".to_string(),
            chat_id: "chat-r2".to_string(),
            conversation_id: Some("conv-nv05a".to_string()),
        },
        subject: subject.to_string(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: test_source(),
        actor: None,
        input_messages: vec![u1, u2],
        assistant_messages: vec![TranscriptAssistantMessage::complete(a1)],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let mut receipt = MemoryTurnProjectionReceiptV2 {
        soul_source_admission: Some(SoulTurnSourceAdmissionV1 {
            purpose: SoulTurnSourcePurposeV1::Growth,
            owner: soul_owner.clone(),
            basis: SubjectSoulExpectedStateV1::PristineAbsent,
        }),
        schema_version: PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
        receipt_ref: String::new(),
        signing_key_id: String::new(),
        issued_at: now,
        expires_at: now + 86_400,
        identity: ProceduralProjectionIdentityV1 {
            projection_id: "proj-nv05a".to_string(),
            memory_space_id: space.to_string(),
            mounted_subject_id: subject.to_string(),
            channel: "cli".to_string(),
            chat_id: "chat-r2".to_string(),
            conversation_id: "conv-nv05a".to_string(),
            turn_id: "turn-1".to_string(),
        },
        applicability: ProceduralApplicabilityContextV1::try_new(None, None, None).unwrap(),
        standard_agent_skills: Vec::new(),
        runtime_skills: Vec::new(),
        agent_tool_experiences: Vec::new(),
        task_learnings: Vec::new(),
        selection_digest: String::new(),
        delivery_digest: sha("delivery-nv05a"),
        authority_tag: String::new(),
    };
    sel_auth.sign(&mut receipt).unwrap();
    let mut evidence = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: None,
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
        conversation_id: "conv-nv05a".to_string(),
        turn_id: "turn-1".to_string(),
        canonical_turn_digest: canonical_turn_learning_digest(&delta).unwrap(),
        tool_call_count: 0,
        selection_receipt: Some(receipt),
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: Vec::new(),
        authority: ProceduralFeedbackAuthorityV2::Empty,
        learning_evidence_digest: String::new(),
    };
    evidence.learning_evidence_digest = evidence.canonical_digest().unwrap();

    let mut turn_rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        1,
        &delta,
        Vec::new(),
        Some(evidence),
        now + 3,
    )
    .unwrap();
    turn_rec.source_scope = Some(Box::new(access.clone()));
    let asst_seq = turn_rec.assistant_messages[0].message.sequence;
    turn_rec.perception_source_uses = vec![TranscriptPerceptionSourceUseV1 {
        source: episode_src.clone(),
        first_affected_assistant_sequence: asst_seq,
        delivery: PerceptionReplyEvidenceV1::HostAttested {
            receipt_digest: sha("receipt-nv05a"),
        },
    }];
    ConversationTranscriptStore::append_turn_intent(
        &platform,
        &TranscriptAppendIntent {
            record: turn_rec.clone(),
            conversation_alias: None,
        },
    )
    .unwrap();

    let turn_key = TranscriptTurnHeader::storage_key_for(&key, subject, "turn-1");
    let before_hdr: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let msg1_id = before_hdr.settled_summary.as_ref().unwrap().message_refs[0]
        .message_id
        .clone();
    let msg2_id = before_hdr.settled_summary.as_ref().unwrap().message_refs[1]
        .message_id
        .clone();
    let before_perc_digest = CanonicalTurnCommitmentV1::from_turn_header(&before_hdr)
        .unwrap()
        .perception_dependent_digest(before_hdr.lifecycle_state)
        .unwrap();

    // 3. Seed PerceptionSourceDependentsRootV1 with exact TranscriptTurn edge.
    let perc_root = PerceptionSourceDependentsRootV1::new(
        episode_src.clone(),
        vec![PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::TranscriptTurn,
            memory_space_id: space.to_string(),
            subject_id: subject.to_string(),
            relationship_id: None,
            owner_key: turn_key.clone(),
            owner_revision: Some(before_hdr.turn_seq),
            content_digest: before_perc_digest.clone(),
        }],
    )
    .unwrap();
    platform
        .storage()
        .commit(
            WriteBatch::new("seed-nv05a-perc").with_mutation(Mutation::PutJson {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.to_string(),
                key: ep_key.clone(),
                value: serde_json::to_value(&perc_root).unwrap(),
            }),
        )
        .unwrap();

    // 4. Seed TWO LongTermMemory owners + facets + Memory Graph + active RuntimeSkill.
    let make_msg_ref = |mid: &str| TranscriptEvidenceRef {
        canonical_turn_digest: Some(turn_rec.canonical_turn_digest.clone()),
        memory_space_id: space.to_string(),
        channel_id: "cli".to_string(),
        conversation_id: "conv-nv05a".to_string(),
        turn_id: "turn-1".to_string(),
        message_id: Some(mid.to_string()),
        subject_id: Some(subject.to_string()),
        authority: Some(MemoryEvidenceAuthority::UserAsserted),
    };
    let ref1 = make_msg_ref(&msg1_id);
    let ref2 = make_msg_ref(&msg2_id);

    let make_entry = |topic: &str, content: &str, ev_ref: &TranscriptEvidenceRef| {
        let draft = LongTermMemoryDraft {
            kind: LongTermMemoryKind::Preference,
            topic: topic.to_string(),
            content: content.to_string(),
            keywords: vec![topic.to_string()],
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some("chat-r2".to_string()),
            source_type: None,
            source_scope: None,
            subject_visibility: MemorySubjectVisibilityPolicy::Private(Box::new(access.clone())),
            provenance: LongTermMemoryProvenance::new(
                MemoryEvidenceAuthority::ProgramMemoryCanonical,
            ),
            confidence: None,
            freshness: None,
            stale_hint: None,
            supporting_citations: vec![ev_ref.display_citation()],
            canonical_entities: Vec::new(),
            evidence_count: Some(1),
            observed_at: Some(now + 4),
            source_revision: Some(1),
            governed_evidence_refs: Vec::new(),
        };
        let mut e = match plan_long_term_memory_upsert(None, &draft, now + 4, None) {
            LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
            other => panic!("unexpected plan: {other:?}"),
        };
        e.transcript_sources = vec![ev_ref.clone()];
        e
    };
    let entry1 = make_entry("mango", "User likes mango", &ref1);
    let entry2 = make_entry("oolong", "User likes oolong tea", &ref2);

    let mut lt_batch = WriteBatch::new("seed-nv05a-lt-graph-skill");
    let mut head_bindings = Vec::new();
    let mut facet_changes = BTreeMap::new();
    let mut owner_refs = Vec::new();
    for entry in [&entry1, &entry2] {
        let mat = LongTermMemoryVersionMaterial::from_current_projection(
            space,
            space,
            entry,
            now + 4,
            None,
            Vec::new(),
        )
        .unwrap();
        let head = LongTermMemoryHeadManifest {
            schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
            memory_space_id: space.to_string(),
            factual_owner_id: space.to_string(),
            owner_ref: mat.owner_ref.clone(),
            current_revision: mat.owner_revision,
            retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
                owner_revision: mat.owner_revision,
                content_digest: mat.content_digest.clone(),
            }],
            terminal_transition_ref: None,
            manifest_revision: 1,
        };
        head_bindings.push(LongTermMemoryVersionHeadBinding::from_head(&head).unwrap());
        lt_batch.mutations.push(Mutation::PutJson {
            namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
            key: long_term_version_material_key(space, space, &head.owner_ref, 1).unwrap(),
            value: serde_json::to_value(&mat).unwrap(),
        });
        lt_batch.mutations.push(Mutation::PutJson {
            namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
            key: long_term_version_head_key(space, space, &head.owner_ref).unwrap(),
            value: serde_json::to_value(&head).unwrap(),
        });
        let facet = build_long_term_memory_facet_index_doc(
            entry,
            space.to_string(),
            vec![space.to_string()],
            1,
        )
        .unwrap();
        facet_changes.insert(head.owner_ref.clone(), Some(Box::new(facet)));
        owner_refs.push(head.owner_ref);
    }
    let scope_manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
        space,
        space,
        1,
        head_bindings,
        Vec::new(),
    )
    .unwrap();
    lt_batch.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
        key: long_term_version_scope_manifest_key(space, space).unwrap(),
        value: serde_json::to_value(&scope_manifest).unwrap(),
    });
    let facet_plan = platform
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, space, facet_changes, space)
        })
        .unwrap();
    lt_batch.mutations.extend(facet_plan.mutations);

    let nodes = vec![
        MemoryGraphNode {
            node_id: "node:mango".to_string(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: "mango".to_string(),
            evidence_refs: vec![ref1.display_citation()],
        },
        MemoryGraphNode {
            node_id: "node:oolong".to_string(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: "oolong".to_string(),
            evidence_refs: vec![ref2.display_citation()],
        },
    ];
    let backlinks = vec![
        EvidenceBacklink {
            source_kind: "transcript_message".to_string(),
            source_id: ref1.display_citation(),
            fingerprint: "fp:mango".to_string(),
        },
        EvidenceBacklink {
            source_kind: "transcript_message".to_string(),
            source_id: ref2.display_citation(),
            fingerprint: "fp:oolong".to_string(),
        },
    ];
    let graph = plan_temporal_memory_graph_write(
        "seed.nv05a",
        nodes,
        Vec::<MemoryGraphEdge>::new(),
        backlinks,
    );
    assert!(
        graph.accepted,
        "graph seed failed: {:?}",
        graph.gate_failures
    );
    let persistence = build_memory_graph_persistence_plan(
        space.to_string(),
        subject.to_string(),
        1,
        graph.nodes.clone(),
        graph.edges.clone(),
        graph.backlinks.clone(),
        vec![
            MemoryGraphOwnerBinding {
                node_id: "node:mango".to_string(),
                owner_ref: owner_refs[0].clone(),
                owner_revision: 1,
                visible: true,
            },
            MemoryGraphOwnerBinding {
                node_id: "node:oolong".to_string(),
                owner_ref: owner_refs[1].clone(),
                owner_revision: 1,
                visible: true,
            },
        ],
    );
    assert!(persistence.accepted);
    lt_batch.mutations.extend(
        temporal_memory_graph_plan_mutations(&graph, &persistence, None)
            .unwrap()
            .mutations,
    );

    let skill_record = make_runtime_skill(space, subject, now + 4);
    let skill_key = skill_record.physical_key.clone();
    let skill_scope = skill_record.owning_scope.clone();
    let skill_manifest = RuntimeSkillScopeManifest::build(
        1,
        space,
        skill_scope.clone(),
        vec![RuntimeSkillOwnerBinding::from_record(&skill_record).unwrap()],
        64,
    )
    .unwrap();
    lt_batch.mutations.push(Mutation::PutJson {
        namespace: RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
        key: skill_key.clone(),
        value: serde_json::to_value(&skill_record).unwrap(),
    });
    lt_batch.mutations.push(Mutation::PutJson {
        namespace: RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
        key: runtime_skill_scope_manifest_key(space, &skill_scope).unwrap(),
        value: serde_json::to_value(&skill_manifest).unwrap(),
    });
    platform.storage().commit(lt_batch).unwrap();

    // 5. Found SubjectSoul citing turn-1 so single-item DeleteRaw must withdraw Soul lineage cleanly.
    let scope_key = subject_soul_scope_key(space, subject, &soul_owner.soul_id).unwrap();
    let mat_key =
        subject_soul_revision_material_key(space, subject, &soul_owner.soul_id, 1, 1).unwrap();
    let SubjectSoulProvisionPlanV1::Commit {
        head,
        manifest,
        material,
        core,
        core_document,
        revision_ledger,
        revision_ledger_document,
        intent_digest,
        ..
    } = plan_subject_soul_provision_v1(
        &soul_owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: "op-nv05a-found".to_string(),
            human_actor_subject_id: "subject:human:owner".to_string(),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("careful".to_string()),
                    non_negotiables: vec!["truth".to_string()],
                    boundary_doctrine: None,
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(now + 5),
        },
        &SubjectSoulExpectedStateV1::PristineAbsent,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                physical_key: mat_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".to_string(),
                physical_key: scope_key.clone(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".to_string(),
                physical_key: scope_key.clone(),
            },
        }),
        now + 5,
    )
    .unwrap()
    else {
        panic!("expected founding commit");
    };
    let founded_snap = SubjectSoulVerifiedSnapshotV1 {
        head: *head.clone(),
        manifest: *manifest.clone(),
        current_material: Some(*material.clone()),
        current_core: Some(*core.clone()),
        current_core_document: Some(*core_document.clone()),
        current_revision_ledger: Some(*revision_ledger.clone()),
        current_revision_ledger_document: Some(*revision_ledger_document.clone()),
    };
    let tx_src = SubjectSoulSourceRefV1::from_transcript(&turn_rec).unwrap();
    let sm_ns = SubjectSoulGenerationLayerKindV1::SelfModel.canonical_namespace();
    let sm_key = soul_layer_key(&soul_owner, sm_ns, "current").unwrap();
    let sm_doc = SubjectSoulOwnedDocumentV1::new(
        &soul_owner,
        1,
        Some(1),
        &SubjectSoulManifestAddressV1 {
            namespace: sm_ns.to_string(),
            physical_key: sm_key.clone(),
        },
        &json!({"note": "derived from turn-1"}),
    )
    .unwrap()
    .with_source_lineage(vec![tx_src])
    .unwrap();
    let SubjectSoulGenerationLayerDeltaPlanV1::Commit {
        post_head: sm_head,
        post_manifest: sm_manifest,
        ..
    } = plan_subject_soul_generation_layer_delta_v1(
        &soul_owner,
        &SubjectSoulGenerationLayerBasisV1::Verified {
            snapshot: Box::new(founded_snap),
        },
        &SubjectSoulGenerationLayerIntentV1 {
            operation_id: "op-nv05a-sm".to_string(),
            authority: SubjectSoulGenerationLayerAuthorityV1::MountedAgentPersona {
                actor_subject_id: subject.to_string(),
            },
            mutations: vec![SubjectSoulGenerationLayerMutationV1::Upsert {
                layer: SubjectSoulGenerationLayerKindV1::SelfModel,
                expected_previous_digest: None,
                document: Box::new(sm_doc.clone()),
            }],
        },
        now + 6,
    )
    .unwrap()
    else {
        panic!("expected SelfModel commit");
    };
    let soul_identity = MemoryMutationOperationIdentity::new(
        "op-nv05a-found",
        space,
        subject,
        subject,
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let soul_plan = SubjectSoulStoreMutationPlan::new(
        soul_identity,
        "tx-nv05a-found".to_string(),
        &intent_digest,
        SubjectSoulExpectedStateV1::PristineAbsent,
        SubjectSoulStorePostImage {
            head: *sm_head.clone(),
            manifest: *sm_manifest.clone(),
            current_material: Some(*material.clone()),
            current_core: Some(*core),
            current_core_document: Some(*core_document.clone()),
            current_ledger: Some(*revision_ledger),
            current_ledger_document: Some(*revision_ledger_document.clone()),
        },
        WritePrivilege::SoulGovernance,
        vec![
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*sm_head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*sm_manifest).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                key: mat_key,
                value: serde_json::to_value(&*material).unwrap(),
            },
            Mutation::PutJson {
                namespace: "self_authored_core".to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*core_document).unwrap(),
            },
            Mutation::PutJson {
                namespace: "core_revision_ledger".to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*revision_ledger_document).unwrap(),
            },
            Mutation::PutJson {
                namespace: sm_ns.to_string(),
                key: sm_key.clone(),
                value: serde_json::to_value(&sm_doc).unwrap(),
            },
            Mutation::AppendEvent(
                MemoryStoreEvent::new(
                    "ev-nv05a-found",
                    MemoryStoreEventKind::MemoryControl,
                    platform.event_scope().clone(),
                    now + 6,
                )
                .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
                .with_record_key(&scope_key),
            ),
        ],
        Vec::new(),
        Vec::new(),
        now + 6,
    )
    .unwrap();
    platform
        .soul_store()
        .commit_subject_soul_mutation(soul_plan, &rt_budget)
        .unwrap();
    assert!(platform
        .storage()
        .get_json(sm_ns, &sm_key)
        .unwrap()
        .is_some());

    // 6. Execute single-item DeleteRaw on `msg1_id` with real SdkTranscriptLifecycleHooks!
    let hooks = SdkTranscriptLifecycleHooks::new(
        platform.storage().clone(),
        platform.event_scope().clone(),
        rt_budget.clone(),
    );
    let del_rep = platform
        .transcript_store()
        .delete_raw_in_scope(
            subject,
            &key,
            &TranscriptLifecycleGranularity::Item {
                turn_id: "turn-1".to_string(),
                item_id: msg1_id,
            },
            now + 10,
            &tx_budget,
            Some(&access),
            &hooks,
        )
        .expect("single-item DeleteRaw on msg-1 must succeed");
    assert_eq!(del_rep.affected_items, 1);

    // 7a. Facet index for owner1 (msg-1) MUST be withdrawn while owner2 (msg-2) survives!
    let facet_docs = platform
        .storage()
        .with_snapshot(|snap| snap.list_json_prefix(MEMORY_FACET_INDEX_NAMESPACE, ""))
        .unwrap();
    let has_facet_owner = |owner_id: &str| {
        facet_docs.iter().any(|(_, v)| {
            v.get("owner_ref")
                .and_then(|o| o.get("owner_id"))
                .and_then(|s| s.as_str())
                == Some(owner_id)
        })
    };
    assert!(
        !has_facet_owner(&owner_refs[0].owner_id),
        "deleted message's LongTerm facet must be withdrawn atomically"
    );
    assert!(
        has_facet_owner(&owner_refs[1].owner_id),
        "sibling message's LongTerm facet must survive"
    );

    // 7b. Memory Graph drops `node:mango` while keeping `node:oolong`!
    let graph_nodes = platform
        .storage()
        .with_snapshot(|snap| snap.list_json_prefix(MEMORY_GRAPH_NODE_NAMESPACE, ""))
        .unwrap();
    assert!(
        !graph_nodes
            .iter()
            .any(|(_, v)| v.get("node_id").and_then(|s| s.as_str()) == Some("node:mango")),
        "deleted message's Memory Graph node must be withdrawn"
    );
    assert!(
        graph_nodes
            .iter()
            .any(|(_, v)| v.get("node_id").and_then(|s| s.as_str()) == Some("node:oolong")),
        "sibling message's Memory Graph node must survive"
    );

    // 7c. PerceptionSourceDependentsRootV1 edge digest updates to match post-delete header!
    let after_hdr: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let expected_after_perc = CanonicalTurnCommitmentV1::from_turn_header(&after_hdr)
        .unwrap()
        .perception_dependent_digest(after_hdr.lifecycle_state)
        .unwrap();
    assert_ne!(before_perc_digest, expected_after_perc);
    let after_perc: PerceptionSourceDependentsRootV1 = serde_json::from_value(
        platform
            .storage()
            .get_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &ep_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(after_perc.edges.len(), 1);
    assert_eq!(after_perc.edges[0].content_digest, expected_after_perc);

    // 7d. SubjectSoul stays healthy (`Active`, zero `RepairRequired`) and RuntimeSkill stays `Active`.
    let soul_read = platform
        .soul_store()
        .read_verified_subject_soul(
            space,
            &soul_owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.to_string(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            &rt_budget,
        )
        .expect("SubjectSoul must stay healthy after item DeleteRaw");
    assert!(matches!(
        soul_read.outcome,
        SubjectSoulReadOutcomeV1::Verified { .. }
    ));
    assert!(
        platform
            .storage()
            .get_json(sm_ns, &sm_key)
            .unwrap()
            .is_none(),
        "Soul SelfModel layer citing turn-1 MUST be withdrawn atomically on single-item DeleteRaw"
    );
    let after_skill: RuntimeSkillOwnerRecord = serde_json::from_value(
        platform
            .storage()
            .get_json(RUNTIME_SKILL_RECORD_NAMESPACE, &skill_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        after_skill.lifecycle.state,
        RuntimeSkillLifecycleState::Active
    );
    // Verify Recall, Soul, Selection, RuntimeSkill, and Subject Learning Graph verifiers are 100% clean!
    platform
        .storage()
        .with_snapshot(|snap| {
            let recall_findings = crate::storage::backend::DomainMaintenanceHook::verify_domain(
                &crate::runtime::recall_store::verify::RecallDomainVerifier,
                snap,
            )?;
            assert!(
                recall_findings.is_empty(),
                "RecallDomainVerifier must be clean after NV-05A: {recall_findings:?}"
            );
            crate::runtime::procedural_store::selection::validate_selection_store_image_in_snapshot(
                snap,
            )?;
            crate::runtime::procedural_store::experience_graph::validate_runtime_skill_store_image_in_snapshot(
                snap,
                64,
                "nv05a_verify",
            )?;
            crate::runtime::procedural_store::verify::validate_subject_learning_graph_in_snapshot(
                snap,
                "nv05a_verify",
            )?;
            Ok(())
        })
        .unwrap();
}
