use super::*;

fn perception_scope() -> PerceptionScope {
    PerceptionScope {
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        relationship_id: None,
        session_id: "session".into(),
        turn_id: None,
        step_id: None,
    }
}

fn broad_pause_policy_state() -> BackendTransactionState {
    use crate::store_internal::schema::{
        control_plane_scope_manifest_key, ControlPlaneScopeEntry, ControlPlaneScopeManifest,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    };
    let policy = bm_core::memory::MemoryLongTermGovernancePolicy {
        schema_version: bm_core::memory::LONG_TERM_CONTROL_SCHEMA_VERSION,
        policy_revision: 1,
        memory_space_id: "space".into(),
        policy_id: "pause-all".into(),
        kind: "pause".into(),
        selector: bm_core::memory::MemoryGovernanceSelector {
            memory_space_id: Some("space".into()),
            subject_id: None,
            kind: None,
            topic_pattern: None,
            source_chat_id: None,
            source_scope: None,
        },
        duration: None,
        expires_at: None,
        reason: "test".into(),
        created_at: 1,
        updated_at: 1,
    };
    let policy_value = serde_json::to_value(policy).expect("policy JSON");
    let namespace = bm_core::memory::LONG_TERM_GOVERNANCE_POLICY_NAMESPACE;
    let policy_key = "policy:pause-all";
    let entry = ControlPlaneScopeEntry::from_json(namespace, policy_key, &policy_value)
        .expect("policy entry");
    let manifest = ControlPlaneScopeManifest::build(1, "space", "space", [entry], 100)
        .expect("policy manifest");
    let manifest_key = control_plane_scope_manifest_key("space", "space").expect("manifest key");
    let mut state = BackendTransactionState::default();
    state
        .json
        .insert((namespace.into(), policy_key.into()), policy_value);
    state.json.insert(
        (CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(), manifest_key),
        serde_json::to_value(manifest).expect("manifest JSON"),
    );
    state
}

fn digest(byte: char) -> String {
    format!("sha256:{}", byte.to_string().repeat(64))
}

fn episode() -> PerceptionEpisodeEvidenceV1 {
    PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host".into(),
            device_id: Some("device".into()),
            source_id: "camera".into(),
            source_generation: 1,
        },
        revoke_epoch: 1,
        authorization_generation: 1,
        episode_id: "episode".into(),
        input_id: "input".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1),
            presented_at_unix_ms: 2,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        audio_free_video_sha256: None,
        observation: None,
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: "input".into(),
            packet_id: "packet".into(),
            turn_id: "turn".into(),
            final_request_sha256: digest('a'),
            sent_media_sha256: digest('b'),
            receipt_sha256: digest('c'),
        }),
        media: None,
    }
}

fn closed_snapshot_image() -> BackendTransactionState {
    let episode = episode();
    let source = episode.source_ref().expect("source ref");
    let key = episode.key().expect("episode key");
    let identity = perception_source_fence_key(
        &episode.memory_space_id,
        &episode.subject_id,
        episode.relationship_id.as_deref(),
        &episode.source,
    )
    .expect("source identity");
    let root =
        PerceptionSourceDependentsRootV1::new(source, Vec::new()).expect("empty source root");
    let authorization = PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: episode.memory_space_id.clone(),
        subject_id: episode.subject_id.clone(),
        relationship_id: episode.relationship_id.clone(),
        source: episode.source.clone(),
        source_kind: episode.source_kind,
        revoke_epoch: episode.revoke_epoch,
        authorization_generation: episode.authorization_generation,
        retention_ceiling: episode.retention_ceiling,
        user_consent_attested: true,
        policy_manifest_revision: 0,
        policy_manifest_digest: None,
        updated_at_unix_secs: 1,
    };
    let historical = project_perception_historical_authorization(&episode, &authorization)
        .expect("historical authorization");
    let count = PerceptionSourceEpisodeCountV1::from_episode(&episode, 1, 1);
    let mut state = BackendTransactionState::default();
    for (namespace, key, value) in [
        (
            PERCEPTION_EPISODE_NAMESPACE,
            key.clone(),
            serde_json::to_value(episode).expect("episode JSON"),
        ),
        (
            PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
            key.clone(),
            serde_json::to_value(root).expect("root JSON"),
        ),
        (
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
            identity.clone(),
            serde_json::to_value(authorization).expect("auth JSON"),
        ),
        (
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
            key.clone(),
            serde_json::to_value(historical).expect("historical JSON"),
        ),
        (
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
            identity,
            serde_json::to_value(count).expect("count JSON"),
        ),
    ] {
        state.json.insert((namespace.into(), key), value);
    }
    state
}

fn media_episode() -> PerceptionEpisodeEvidenceV1 {
    let mut episode = episode();
    episode.retention_ceiling = PerceptionRetentionCeiling::DurableMedia;
    episode.observation = Some(VisualObservation {
        input_id: episode.input_id.clone(),
        source_key: episode.source.clone(),
        scope: perception_scope(),
        revoke_epoch: episode.revoke_epoch,
        observed_at_unix_ms: episode.time.observed_at_unix_ms,
        text: "今天穿了红裙子。".into(),
        search_terms: Vec::new(),
        uncertainty: bm_core::memory::VisualObservationUncertainty::Low,
        classification: bm_core::memory::VisualClassification {
            subject_attribution: bm_core::memory::SubjectAttribution::ContextualCurrentUser,
            attribution_confidence: bm_core::memory::AttributionConfidence::High,
            visible_person_count: Some(1),
            third_party_present: false,
            sensitivity: bm_core::memory::VisualSensitivity::Ordinary,
            minor_present: false,
            sensitive_document_present: false,
            attribution_evidence_refs: vec!["interaction".into()],
            conflicting_evidence: false,
        },
        evidence_origin: bm_core::memory::VisualEvidenceOrigin::HostAttestedReply {
            delivery_receipt_digest: digest('c'),
            reply_digest: digest('d'),
        },
    });
    episode.media = Some(PerceptionMediaOwnerRefV1 {
        key: perception_media_storage_key(&episode.key().expect("episode key")),
        sha256: format!("sha256:{:x}", Sha256::digest(b"image")),
        mime: "image/png".into(),
        byte_len: 5,
    });
    episode
}

#[test]
fn optional_media_owner_does_not_change_semantic_episode_source() {
    let episode = media_episode();
    let mut semantic_only = episode.clone();
    semantic_only.media = None;
    let semantic = semantic_only.source_ref().expect("semantic source");
    assert_eq!(episode.source_ref().expect("media source"), semantic);
    let projected = project_perception_semantic_archive_doc(
        PERCEPTION_EPISODE_NAMESPACE,
        &episode.key().expect("episode key"),
        &serde_json::to_value(&episode).expect("episode JSON"),
    )
    .expect("semantic projection")
    .expect("episode is included");
    let projected_episode: PerceptionEpisodeEvidenceV1 =
        bm_core::compact_runtime::json::from_value(projected).expect("projected episode");
    assert!(projected_episode.media.is_none());
    assert_eq!(
        projected_episode.source_ref().expect("projected source"),
        semantic
    );

    let source = episode.source_ref().expect("source");
    let media = episode.media.as_ref().expect("media");
    let root = PerceptionSourceDependentsRootV1::new(
        source.clone(),
        vec![PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::MediaEvidence,
            memory_space_id: source.memory_space_id.clone(),
            subject_id: source.subject_id.clone(),
            relationship_id: source.relationship_id.clone(),
            owner_key: media.key.clone(),
            owner_revision: None,
            content_digest: media.sha256.clone(),
        }],
    )
    .expect("media root");
    let projected_root = project_perception_semantic_archive_doc(
        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        &episode.key().expect("episode key"),
        &serde_json::to_value(&root).expect("root JSON"),
    )
    .expect("root projection")
    .expect("root is included");
    let projected_root: PerceptionSourceDependentsRootV1 =
        bm_core::compact_runtime::json::from_value(projected_root).expect("projected root");
    projected_root.validate_contract().expect("canonical root");
    assert!(projected_root.edges.is_empty());
    assert_eq!(projected_root.source, semantic);
}

#[test]
fn snapshot_import_requires_closed_visual_source_graph() {
    let valid = closed_snapshot_image();
    validate_perception_store_image(&valid).expect("closed visual snapshot");

    let mut historical_only = valid.clone();
    historical_only
        .json
        .retain(|(namespace, _), _| namespace != PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE);
    validate_perception_store_image(&historical_only)
        .expect("historical evidence remains valid without live capture authority");

    let mut missing_historical = valid.clone();
    missing_historical
        .json
        .retain(|(namespace, _), _| namespace != PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE);
    assert!(validate_perception_store_image(&missing_historical).is_err());

    let mut missing_root = valid.clone();
    missing_root
        .json
        .retain(|(namespace, _), _| namespace != PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE);
    assert!(validate_perception_store_image(&missing_root).is_err());

    let mut wrong_count = valid.clone();
    for ((namespace, _), value) in &mut wrong_count.json {
        if namespace == PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE {
            value["active_count"] = serde_json::json!(0);
        }
    }
    assert!(validate_perception_store_image(&wrong_count).is_err());

    let mut banned = valid;
    let episode = episode();
    let ban = PerceptionSourceRetentionBanV1 {
        subject_incarnation: episode.source.subject_incarnation,
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: episode.memory_space_id.clone(),
        subject_id: episode.subject_id.clone(),
        relationship_id: episode.relationship_id.clone(),
        host_id: episode.source.host_id.clone(),
        device_id: episode.source.device_id.clone(),
        source_id: episode.source.source_id.clone(),
        policy_revision: 1,
        retention_ceiling: PerceptionRetentionCeiling::EphemeralSession,
        updated_at_unix_secs: 1,
    };
    banned.json.insert(
        (
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
            ban.key().expect("ban key"),
        ),
        serde_json::to_value(ban).expect("ban JSON"),
    );
    assert!(validate_perception_store_image(&banned).is_err());
}

#[test]
fn media_archive_requires_exact_blob_and_semantic_projection_removes_it() {
    let episode = media_episode();
    let media = episode.media.as_ref().expect("media owner");
    let key = episode.key().expect("episode key");
    let source = episode.source_ref().expect("source");
    let root = PerceptionSourceDependentsRootV1::new(
        source.clone(),
        vec![PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::MediaEvidence,
            memory_space_id: source.memory_space_id.clone(),
            subject_id: source.subject_id.clone(),
            relationship_id: source.relationship_id.clone(),
            owner_key: media.key.clone(),
            owner_revision: None,
            content_digest: media.sha256.clone(),
        }],
    )
    .expect("media root");
    let mut image = closed_snapshot_image();
    let identity = perception_source_fence_key(
        &episode.memory_space_id,
        &episode.subject_id,
        episode.relationship_id.as_deref(),
        &episode.source,
    )
    .expect("identity");
    let mut active: PerceptionSourceAuthorizationV1 = bm_core::compact_runtime::json::from_value(
        image.json[&(
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
            identity.clone(),
        )]
            .clone(),
    )
    .expect("active auth");
    active.retention_ceiling = PerceptionRetentionCeiling::DurableMedia;
    let historical = project_perception_historical_authorization(&episode, &active)
        .expect("historical media auth");
    image.json.insert(
        (PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()),
        serde_json::to_value(&episode).expect("episode JSON"),
    );
    image.json.insert(
        (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.clone()),
        serde_json::to_value(root).expect("root JSON"),
    );
    image.json.insert(
        (PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), identity),
        serde_json::to_value(active).expect("active JSON"),
    );
    image.json.insert(
        (
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key.clone(),
        ),
        serde_json::to_value(historical).expect("historical JSON"),
    );
    image.blobs.insert(
        (PERCEPTION_MEDIA_NAMESPACE.into(), media.key.clone()),
        b"image".to_vec(),
    );
    validate_perception_store_image(&image).expect("exact media image");

    let mut missing = image.clone();
    missing.blobs.clear();
    assert!(validate_perception_store_image(&missing).is_err());
    let mut wrong_digest = image.clone();
    wrong_digest.blobs.insert(
        (PERCEPTION_MEDIA_NAMESPACE.into(), media.key.clone()),
        b"other".to_vec(),
    );
    assert!(validate_perception_store_image(&wrong_digest).is_err());

    let mut semantic = image;
    for ((namespace, document_key), value) in &mut semantic.json {
        if document_key != &key {
            continue;
        }
        if let Some(projected) =
            project_perception_semantic_archive_doc(namespace, document_key, value)
                .expect("semantic projection")
        {
            *value = projected;
        }
    }
    semantic.blobs.clear();
    validate_perception_store_image(&semantic)
        .expect("ExcludePrivate semantic image retains exact source without media");

    let mut downgraded = semantic;
    let historical_value = downgraded
        .json
        .get_mut(&(PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(), key))
        .expect("historical owner");
    historical_value["retention_ceiling"] =
        serde_json::to_value(PerceptionRetentionCeiling::EphemeralSession).expect("ceiling JSON");
    assert!(validate_perception_store_image(&downgraded).is_err());
}

#[test]
fn archive_replay_cannot_override_local_tombstone_ban_or_stricter_authority() {
    let episode = episode();
    let key = episode.key().expect("episode key");
    let identity = perception_source_fence_key(
        &episode.memory_space_id,
        &episode.subject_id,
        episode.relationship_id.as_deref(),
        &episode.source,
    )
    .expect("identity");
    let mut image = closed_snapshot_image();
    image
        .json
        .retain(|(namespace, _), _| namespace != PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE);
    let request = crate::StoreScopedProjectionReplaceRequest {
        scope: crate::StoreScopedProjectionScope::subject("space", "soul").expect("subject scope"),
        json_namespaces: crate::store_internal::schema::store_memory_space_archive_json_namespaces(
        )
        .map(str::to_string)
        .collect(),
        json_docs: image
            .json
            .into_iter()
            .map(|((namespace, key), value)| crate::StoreSnapshotJsonDoc {
                namespace,
                key,
                value,
            })
            .collect(),
        events: Vec::new(),
        preserve_protected_owner_state: true,
        source_closure: None,
    };
    let validate = |local: &BTreeMap<(String, String), serde_json::Value>| {
        crate::store_internal::transaction::validate_visual_archive_import_against_live(
            &request,
            |namespace, key| Ok(local.get(&(namespace.into(), key.into())).cloned()),
        )
    };
    validate(&BTreeMap::new()).expect("historical archive without local revocation");

    let tombstone = PerceptionEpisodeTombstoneV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: episode.memory_space_id.clone(),
        subject_id: episode.subject_id.clone(),
        source: episode.source.clone(),
        revoke_epoch: episode.revoke_epoch,
        episode_id: episode.episode_id.clone(),
        withdrawn_content_digest: episode.content_digest().expect("source digest"),
        deleted_at_unix_secs: 3,
    };
    let mut tombstoned = BTreeMap::new();
    tombstoned.insert(
        (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key),
        serde_json::to_value(tombstone).expect("tombstone JSON"),
    );
    assert!(validate(&tombstoned).is_err());

    let ban = PerceptionSourceRetentionBanV1 {
        subject_incarnation: episode.source.subject_incarnation,
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: episode.memory_space_id.clone(),
        subject_id: episode.subject_id.clone(),
        relationship_id: episode.relationship_id.clone(),
        host_id: episode.source.host_id.clone(),
        device_id: episode.source.device_id.clone(),
        source_id: episode.source.source_id.clone(),
        policy_revision: 1,
        retention_ceiling: PerceptionRetentionCeiling::EphemeralSession,
        updated_at_unix_secs: 1,
    };
    let mut banned = BTreeMap::new();
    banned.insert(
        (
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
            identity.clone(),
        ),
        serde_json::to_value(ban).expect("ban JSON"),
    );
    assert!(validate(&banned).is_err());

    let authority = PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: episode.memory_space_id.clone(),
        subject_id: episode.subject_id.clone(),
        relationship_id: episode.relationship_id.clone(),
        source: episode.source.clone(),
        source_kind: episode.source_kind,
        revoke_epoch: episode.revoke_epoch,
        authorization_generation: episode.authorization_generation,
        retention_ceiling: PerceptionRetentionCeiling::EphemeralSession,
        user_consent_attested: true,
        policy_manifest_revision: 0,
        policy_manifest_digest: None,
        updated_at_unix_secs: 1,
    };
    let mut downgraded = BTreeMap::new();
    downgraded.insert(
        (PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), identity),
        serde_json::to_value(authority).expect("authority JSON"),
    );
    assert!(validate(&downgraded).is_err());
}

#[test]
fn empty_subject_archive_preserves_local_visual_authority_and_taint() {
    let episode = episode();
    let episode_key = episode.key().expect("episode key");
    let identity = perception_source_fence_key(
        &episode.memory_space_id,
        &episode.subject_id,
        episode.relationship_id.as_deref(),
        &episode.source,
    )
    .expect("source identity");
    let mut local = closed_snapshot_image().json;
    let authority_key = (PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), identity);
    let authority = local.get_mut(&authority_key).expect("local authority");
    authority["retention_ceiling"] =
        serde_json::to_value(PerceptionRetentionCeiling::EphemeralSession).expect("ceiling JSON");
    let taint = PerceptionTurnTaintV1 {
        subject_incarnation: episode.source.subject_incarnation,
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: episode.memory_space_id.clone(),
        subject_id: episode.subject_id.clone(),
        session_id: "session".into(),
        turn_id: "turn".into(),
        source_commitments: vec![digest('d')],
        retention_ceiling: PerceptionRetentionCeiling::CurrentTurn,
        first_seen_at_unix_secs: 1,
        updated_at_unix_secs: 1,
    };
    taint.validate_contract().expect("taint contract");
    let taint_key = (
        PERCEPTION_TURN_TAINT_NAMESPACE.into(),
        taint.key().expect("taint key"),
    );
    local.insert(
        taint_key.clone(),
        serde_json::to_value(&taint).expect("taint JSON"),
    );
    let retained_authority = local[&authority_key].clone();
    let retained_taint = local[&taint_key].clone();

    // An empty subject archive replaces memory owners, not the destination's
    // current source authorization or crash-safe visual turn marker.
    let namespaces = crate::store_internal::schema::store_memory_space_archive_json_namespaces()
        .filter(|namespace| *namespace != PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE)
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert!(!namespaces.contains(&PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.to_string()));
    assert!(namespaces.contains(&PERCEPTION_TURN_TAINT_NAMESPACE.to_string()));
    let scope = crate::StoreScopedProjectionScope::subject("space", "soul").expect("subject scope");
    let empty_archive = crate::StoreScopedProjectionReplaceRequest {
        scope: scope.clone(),
        json_namespaces: namespaces.clone(),
        json_docs: Vec::new(),
        events: Vec::new(),
        preserve_protected_owner_state: true,
        source_closure: None,
    };
    let candidate_addresses = crate::store_internal::transaction::scoped_projection_json_addresses(
        &namespaces,
        &local,
        &scope,
        crate::StoreCapacityBudget::full(),
    )
    .expect("empty archive replacement addresses");
    assert!(!candidate_addresses.contains(&authority_key));
    assert!(candidate_addresses.contains(&taint_key));
    let removed = candidate_addresses
        .into_iter()
        .filter(|address| {
            !crate::store_internal::engine::json_document_is_preserved_by_scoped_projection(
                &address.0,
                &local[address],
                &empty_archive,
            )
            .expect("scoped preservation gate")
        })
        .collect::<BTreeSet<_>>();
    assert!(!removed.contains(&taint_key));
    local.retain(|address, _| !removed.contains(address));
    assert_eq!(local.get(&authority_key), Some(&retained_authority));
    assert_eq!(local.get(&taint_key), Some(&retained_taint));

    let mut archived = closed_snapshot_image().json;
    archived.remove(&authority_key);
    assert!(archived.contains_key(&(
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
        episode_key
    )));
    let old_archive = crate::StoreScopedProjectionReplaceRequest {
        scope,
        json_namespaces: namespaces,
        json_docs: archived
            .into_iter()
            .map(|((namespace, key), value)| crate::StoreSnapshotJsonDoc {
                namespace,
                key,
                value,
            })
            .collect(),
        events: Vec::new(),
        preserve_protected_owner_state: true,
        source_closure: None,
    };
    assert!(!old_archive
        .json_docs
        .iter()
        .any(|document| { document.namespace == PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE }));
    assert!(
        crate::store_internal::transaction::validate_visual_archive_import_against_live(
            &old_archive,
            |namespace, key| Ok(local.get(&(namespace.into(), key.into())).cloned()),
        )
        .is_err()
    );
}

#[test]
fn archive_root_rebuild_removes_redacted_transcript_edge() {
    let mut state = closed_snapshot_image();
    let episode = episode();
    let key = episode.key().expect("episode key");
    let source = episode.source_ref().expect("source");
    let old = PerceptionSourceDependentsRootV1::new(
        source.clone(),
        vec![PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::TranscriptTurn,
            memory_space_id: source.memory_space_id.clone(),
            subject_id: source.subject_id.clone(),
            relationship_id: source.relationship_id.clone(),
            owner_key: "redacted-transcript".into(),
            owner_revision: Some(1),
            content_digest: digest('a'),
        }],
    )
    .expect("original root");
    state.json.insert(
        (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.clone()),
        serde_json::to_value(old).expect("root JSON"),
    );
    let mut snapshot = crate::StoreSnapshot::new(
        crate::StoreSchemaManifest::new(
            crate::StoreBackendKind::InMemory,
            crate::ProfileId::DesktopMacosEmbeddedSdk,
            1,
        ),
        state
            .json
            .into_iter()
            .map(|((namespace, key), value)| crate::StoreSnapshotJsonDoc {
                namespace,
                key,
                value,
            })
            .collect(),
        Vec::new(),
        Vec::new(),
    );
    rebuild_perception_archive_roots(&mut snapshot).expect("rebuild disclosed root");
    let rebuilt = snapshot
        .json_docs
        .iter()
        .find(|doc| doc.namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && doc.key == key)
        .expect("rebuilt root");
    let rebuilt: PerceptionSourceDependentsRootV1 =
        bm_core::compact_runtime::json::from_value(rebuilt.value.clone()).expect("typed root");
    assert!(rebuilt.edges.is_empty());
    assert_eq!(rebuilt.source, source);
    let final_image = BackendTransactionState {
        json: snapshot
            .json_docs
            .into_iter()
            .map(|doc| ((doc.namespace, doc.key), doc.value))
            .collect(),
        ..BackendTransactionState::default()
    };
    validate_perception_store_image(&final_image).expect("rebuilt archive is closed");
}

#[test]
fn soul_reverse_edges_follow_live_revision_and_durable_denial() {
    use crate::store_internal::schema::{
        subject_soul_revision_material_key, subject_soul_scope_key,
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
    };
    use bm_core::memory::{
        SelfAuthoredCore, SubjectSoulDeniedRevisionV1, SubjectSoulLifecycleHeadV1,
        SubjectSoulLifecycleStateV1, SubjectSoulManifestOwnerRoleV1, SubjectSoulRevisionMaterialV1,
        SubjectSoulRevisionOriginV1, SubjectSoulRevisionProvenanceV1,
        SubjectSoulScopeManifestEntryV1, SubjectSoulScopeManifestV1, SubjectSoulSourceAuthorityV1,
        SubjectSoulSourceRefV1, SubjectSoulSourceReviewStateV1,
    };
    let source = episode().source_ref().expect("visual source");
    let source_lineage = SubjectSoulSourceRefV1::Perception(source.clone());
    let mut material = SubjectSoulRevisionMaterialV1 {
        schema_version: bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        soul_id: "soul-id".into(),
        generation: 1,
        revision: 1,
        supersedes_revision: None,
        core: SelfAuthoredCore {
            revision: 1,
            identity_anchor: "我记得我见过。".into(),
            ..SelfAuthoredCore::default()
        },
        provenance: SubjectSoulRevisionProvenanceV1 {
            origin: SubjectSoulRevisionOriginV1::SelfAuthoredBootstrap,
            source_authority: SubjectSoulSourceAuthorityV1::SoulSelfGovernance,
            source_subject_id: "soul".into(),
            source_asserted_at: Some(1),
            recorded_at: 1,
            operation_ref: None,
            proposal_ref: Some("proposal".into()),
            source_refs: Vec::new(),
        },
        source_lineage: vec![source_lineage.clone()],
        source_review_basis: None,
        content_digest: String::new(),
    };
    material.refresh_digest().expect("material digest");
    material.validate_contract().expect("valid material");
    let scope_key = subject_soul_scope_key("space", "soul", "soul-id").expect("scope key");
    let material_key =
        subject_soul_revision_material_key("space", "soul", "soul-id", 1, 1).expect("material key");
    let entry = SubjectSoulScopeManifestEntryV1 {
        namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
        physical_key: material_key.clone(),
        owner_role: SubjectSoulManifestOwnerRoleV1::GenerationDerived,
        generation: 1,
        revision: Some(1),
        content_digest: material.content_digest.clone(),
        source_lineage: vec![source_lineage.clone()],
    };
    let mut manifest = SubjectSoulScopeManifestV1 {
        source_review: SubjectSoulSourceReviewStateV1::empty(),
        schema_version: bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        soul_id: "soul-id".into(),
        generation: 1,
        manifest_revision: 1,
        entries: vec![entry],
        closure_digest: String::new(),
    };
    manifest.refresh_digest().expect("manifest digest");
    let mut head = SubjectSoulLifecycleHeadV1 {
        schema_version: bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        soul_id: "soul-id".into(),
        generation: 1,
        state: SubjectSoulLifecycleStateV1::Active,
        current_revision: Some(1),
        current_material_digest: Some(material.content_digest.clone()),
        current_ledger_digest: Some("a".repeat(64)),
        scope_manifest_digest: manifest.closure_digest.clone(),
        retained_revision_refs: Vec::new(),
        retained_tombstone_refs: Vec::new(),
        updated_at: 1,
        head_digest: String::new(),
    };
    head.refresh_digest().expect("head digest");
    let mut json = BTreeMap::from([
        (
            (
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                scope_key.clone(),
            ),
            serde_json::to_value(head.clone()).expect("head JSON"),
        ),
        (
            (
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                scope_key.clone(),
            ),
            serde_json::to_value(&manifest).expect("manifest JSON"),
        ),
        (
            (
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                material_key,
            ),
            serde_json::to_value(&material).expect("material JSON"),
        ),
    ]);
    let live = live_soul_edges_for_source(&json, &source).expect("live edges");
    assert_eq!(live.len(), 2);
    assert!(live
        .iter()
        .any(|edge| edge.kind == PerceptionSourceDependentKindV1::SoulRoot));
    assert!(live
        .iter()
        .any(|edge| edge.kind == PerceptionSourceDependentKindV1::SoulRevision));

    manifest.source_review = SubjectSoulSourceReviewStateV1 {
        epoch: 1,
        pending: None,
        withdrawn_sources: vec![source_lineage],
        denied_revisions: vec![SubjectSoulDeniedRevisionV1 {
            generation: 1,
            revision: 1,
            material_digest: material.content_digest.clone(),
        }],
    };
    manifest.manifest_revision = 2;
    manifest.refresh_digest().expect("denial manifest digest");
    head.scope_manifest_digest = manifest.closure_digest.clone();
    head.refresh_digest().expect("denial head digest");
    json.insert(
        (
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
            scope_key.clone(),
        ),
        serde_json::to_value(head).expect("denial head JSON"),
    );
    json.insert(
        (SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), scope_key),
        serde_json::to_value(&manifest).expect("denial manifest JSON"),
    );
    assert!(live_soul_edges_for_source(&json, &source)
        .expect("denied edges")
        .is_empty());
    assert!(manifest
        .source_review
        .validate_material_read(&material)
        .is_err());
}

fn deletion_images(
    dependent_kind: PerceptionSourceDependentKindV1,
) -> (
    StoreMutationBatch,
    BackendTransactionState,
    BackendTransactionState,
) {
    let episode = episode();
    episode.validate_contract().expect("valid episode");
    let source = episode.source_ref().expect("source ref");
    let key = episode.key().expect("episode key");
    let root = PerceptionSourceDependentsRootV1::new(
        source.clone(),
        vec![PerceptionSourceDependentEdgeV1 {
            kind: dependent_kind,
            memory_space_id: source.memory_space_id.clone(),
            subject_id: source.subject_id.clone(),
            relationship_id: None,
            owner_key: "derived:owner:1".into(),
            owner_revision: Some(1),
            content_digest: digest('d'),
        }],
    )
    .expect("valid dependent root");
    let tombstone = PerceptionEpisodeTombstoneV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: source.memory_space_id.clone(),
        subject_id: source.subject_id.clone(),
        source: source.source.clone(),
        revoke_epoch: source.revoke_epoch,
        episode_id: source.episode_id.clone(),
        withdrawn_content_digest: source.content_digest.clone(),
        deleted_at_unix_secs: 3,
    };
    let mut before = BackendTransactionState::default();
    let authorization = PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: episode.memory_space_id.clone(),
        subject_id: episode.subject_id.clone(),
        relationship_id: episode.relationship_id.clone(),
        source: episode.source.clone(),
        source_kind: episode.source_kind,
        revoke_epoch: episode.revoke_epoch,
        authorization_generation: episode.authorization_generation,
        retention_ceiling: episode.retention_ceiling,
        user_consent_attested: true,
        policy_manifest_revision: 0,
        policy_manifest_digest: None,
        updated_at_unix_secs: 1,
    };
    let historical = project_perception_historical_authorization(&episode, &authorization)
        .expect("historical authorization");
    before.json.insert(
        (
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key.clone(),
        ),
        serde_json::to_value(historical).expect("historical JSON"),
    );
    let count_before = PerceptionSourceEpisodeCountV1::from_episode(&episode, 1, 1);
    let count_after = PerceptionSourceEpisodeCountV1::from_episode(&episode, 2, 0);
    let count_key = count_before.key().expect("count key");
    before.json.insert(
        (
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
            count_key.clone(),
        ),
        serde_json::to_value(&count_before).expect("count before JSON"),
    );
    before.json.insert(
        (PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()),
        serde_json::to_value(&episode).expect("episode JSON"),
    );
    before.json.insert(
        (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.clone()),
        serde_json::to_value(root).expect("root JSON"),
    );
    let mut after = BackendTransactionState::default();
    after.json.insert(
        (
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
            count_key.clone(),
        ),
        serde_json::to_value(&count_after).expect("count after JSON"),
    );
    let fence = PerceptionSourceFenceV1::from_episode_source(&source, 3).expect("source fence");
    let fence_key = fence.key().expect("fence key");
    after.json.insert(
        (PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), fence_key.clone()),
        serde_json::to_value(&fence).expect("fence JSON"),
    );
    after.json.insert(
        (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.clone()),
        serde_json::to_value(&tombstone).expect("tombstone JSON"),
    );
    let batch = StoreMutationBatch {
        transaction_id: "delete-episode".into(),
        operation: "perception_episode_forget".into(),
        scope: StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul"),
        mutations: vec![
            StoreMutation::DeleteJson {
                namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                key: key.clone(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: "perception_evidence".into(),
                record_key: "episode".into(),
            },
            StoreMutation::PutJson {
                namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                key: key.clone(),
                value: serde_json::to_value(tombstone).expect("tombstone JSON"),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: "perception_evidence".into(),
                record_key: "episode".into(),
            },
            StoreMutation::DeleteJson {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key,
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: "perception_evidence".into(),
                record_key: "episode".into(),
            },
            StoreMutation::DeleteJson {
                namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                key: episode.key().expect("episode key"),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: "perception_evidence".into(),
                record_key: "episode".into(),
            },
            StoreMutation::PutJson {
                namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                key: fence_key.clone(),
                value: serde_json::to_value(fence).expect("fence JSON"),
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: "perception_source_fence".into(),
                record_key: fence_key,
            },
            StoreMutation::PutJson {
                namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                key: count_key.clone(),
                value: serde_json::to_value(count_after).expect("count after JSON"),
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: "perception_episode_count".into(),
                record_key: count_key,
            },
        ],
    };
    (batch, before, after)
}

#[test]
fn composed_episode_delete_accepts_derived_owner_removed_in_final_image() {
    let (batch, before, after) =
        deletion_images(PerceptionSourceDependentKindV1::LongTermOwnerRevision);
    validate_perception_transaction_post_image(&batch, &before, &after)
        .expect("the final image has no derived owner");
}

#[test]
fn episode_delete_rejects_unhandled_dependent_kind() {
    let (batch, before, after) = deletion_images(PerceptionSourceDependentKindV1::DerivedSummary);
    assert!(validate_perception_transaction_post_image(&batch, &before, &after).is_err());
}

#[test]
fn episode_deletion_plan_is_read_only_until_composed_commit() {
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::in_memory(crate::ProfileId::DesktopMacosEmbeddedSdk).unwrap(),
    )
    .expect("in-memory Store");
    let episode = episode();
    let source = episode.source_ref().expect("source ref");
    let scope = StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul");
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let perception_scope = perception_scope();
    platform
        .register_perception_source_authorization(
            &perception_scope,
            &episode.source,
            episode.source_kind,
            episode.revoke_epoch,
            episode.authorization_generation,
            episode.retention_ceiling,
            true,
            scope.clone(),
            "authorize-source".into(),
            now_secs,
        )
        .expect("authorize source");
    platform
        .persist_perception_episode(
            episode.clone(),
            None,
            scope,
            "episode-insert".into(),
            now_secs,
        )
        .expect("persist episode");
    let plan = platform
        .plan_perception_episode_deletion(&source, now_secs + 1)
        .expect("plan deletion")
        .expect("active source");
    assert_eq!(plan.mutations.len(), 4);
    assert_eq!(plan.preconditions.len(), 4);
    assert!(plan.blob_preconditions.is_empty());
    assert_eq!(plan.dependents.source, source);
    assert_eq!(
        platform
            .read_json_docs_by_keys(PERCEPTION_EPISODE_NAMESPACE, &[episode.key().unwrap()])
            .expect("read episode")
            .len(),
        1,
        "planning must leave the source untouched",
    );
}

#[test]
fn broad_pause_blocks_durable_visual_media() {
    let state = broad_pause_policy_state();
    assert!(
        broad_visual_retention_blocked_by_policy(&state, "space", "soul", 2)
            .expect("evaluate broad policy")
    );
    let episode = episode();
    let auth_key = perception_source_fence_key("space", "soul", None, &episode.source)
        .expect("authorization key");
    let (revision, digest) = policy_snapshot_from_state(&state, "space").expect("policy snapshot");
    let auth = PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        relationship_id: None,
        source: episode.source,
        source_kind: episode.source_kind,
        revoke_epoch: episode.revoke_epoch,
        authorization_generation: 1,
        retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
        user_consent_attested: true,
        policy_manifest_revision: revision,
        policy_manifest_digest: digest,
        updated_at_unix_secs: 2,
    };
    let mut after = state;
    after.json.insert(
        (
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
            auth_key.clone(),
        ),
        serde_json::to_value(&auth).expect("authorization JSON"),
    );
    let batch = StoreMutationBatch {
        transaction_id: "authorize-under-pause".into(),
        operation: "perception_source_authorize".into(),
        scope: StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul"),
        mutations: vec![StoreMutation::PutJson {
            namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
            key: auth_key.clone(),
            value: serde_json::to_value(auth).expect("authorization JSON"),
            event_kind: MemoryStoreEventKind::MemoryControl,
            plane: "perception_source_authorization".into(),
            record_key: auth_key,
        }],
    };
    assert!(validate_perception_transaction_post_image(
        &batch,
        &BackendTransactionState::default(),
        &after,
    )
    .is_err());
}

#[test]
fn restrictive_auth_downgrade_survives_same_batch_policy_change() {
    let episode = episode();
    let key =
        perception_source_fence_key("space", "soul", None, &episode.source).expect("auth key");
    let old = PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        relationship_id: None,
        source: episode.source.clone(),
        source_kind: episode.source_kind,
        revoke_epoch: episode.revoke_epoch,
        authorization_generation: 1,
        retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
        user_consent_attested: true,
        policy_manifest_revision: 0,
        policy_manifest_digest: None,
        updated_at_unix_secs: 1,
    };
    let mut before = BackendTransactionState::default();
    before.json.insert(
        (
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
            key.clone(),
        ),
        serde_json::to_value(&old).expect("old auth JSON"),
    );
    let mut after = broad_pause_policy_state();
    let mut next = old;
    next.authorization_generation = 2;
    next.retention_ceiling = PerceptionRetentionCeiling::EphemeralSession;
    next.updated_at_unix_secs = 2;
    after.json.insert(
        (
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
            key.clone(),
        ),
        serde_json::to_value(&next).expect("new auth JSON"),
    );
    let batch = StoreMutationBatch {
        transaction_id: "policy-and-source-withdrawal".into(),
        operation: "perception_source_forbid".into(),
        scope: StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul"),
        mutations: vec![StoreMutation::PutJson {
            namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
            key: key.clone(),
            value: serde_json::to_value(next).expect("new auth JSON"),
            event_kind: MemoryStoreEventKind::MemoryControl,
            plane: "perception_source_authorization".into(),
            record_key: key,
        }],
    };
    validate_perception_transaction_post_image(&batch, &before, &after)
        .expect("restrictive auth retains its historical policy anchor");
}

#[test]
fn policy_revision_changed_before_episode_commit_is_rejected() {
    let episode = episode();
    let key = episode.key().expect("episode key");
    let auth_key = perception_source_fence_key("space", "soul", None, &episode.source)
        .expect("authorization key");
    let auth = PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        relationship_id: None,
        source: episode.source.clone(),
        source_kind: episode.source_kind,
        revoke_epoch: episode.revoke_epoch,
        authorization_generation: episode.authorization_generation,
        retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
        user_consent_attested: true,
        policy_manifest_revision: 0,
        policy_manifest_digest: None,
        updated_at_unix_secs: 1,
    };
    let mut after = broad_pause_policy_state();
    after.json.insert(
        (PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), auth_key),
        serde_json::to_value(auth).expect("authorization JSON"),
    );
    after.json.insert(
        (PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()),
        serde_json::to_value(&episode).expect("episode JSON"),
    );
    let root = PerceptionSourceDependentsRootV1::new(
        episode.source_ref().expect("source ref"),
        Vec::new(),
    )
    .expect("root");
    after.json.insert(
        (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.clone()),
        serde_json::to_value(&root).expect("root JSON"),
    );
    let batch = StoreMutationBatch {
        transaction_id: "episode-after-policy-change".into(),
        operation: "perception_episode_persist".into(),
        scope: StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul"),
        mutations: vec![
            StoreMutation::PutJson {
                namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                key: key.clone(),
                value: serde_json::to_value(episode).expect("episode JSON"),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "perception_evidence".into(),
                record_key: "episode".into(),
            },
            StoreMutation::PutJson {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key,
                value: serde_json::to_value(root).expect("root JSON"),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "perception_evidence".into(),
                record_key: "episode".into(),
            },
        ],
    };
    assert!(validate_perception_transaction_post_image(
        &batch,
        &BackendTransactionState::default(),
        &after,
    )
    .is_err());
}

#[test]
fn durable_fence_rejects_reopened_old_source_generation() {
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::in_memory(crate::ProfileId::DesktopMacosEmbeddedSdk)
            .expect("config"),
    )
    .expect("Store");
    let episode = episode();
    let scope = perception_scope();
    let event_scope = StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul");
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    platform
        .register_perception_source_authorization(
            &scope,
            &episode.source,
            episode.source_kind,
            episode.revoke_epoch,
            1,
            PerceptionRetentionCeiling::DurableMedia,
            true,
            event_scope.clone(),
            "authorize".into(),
            now_secs,
        )
        .expect("authorize");
    platform
        .advance_perception_source_fence(
            &scope,
            &episode.source,
            episode.revoke_epoch,
            event_scope,
            "withdraw".into(),
            now_secs + 1,
        )
        .expect("withdraw");
    assert!(platform
        .assert_perception_source_authorized(
            &scope,
            &episode.source,
            episode.source_kind,
            episode.revoke_epoch,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
        )
        .is_err());
    let fence = platform
        .read_perception_source_fence(&scope, &episode.source)
        .expect("read durable fence")
        .expect("fence remains in Store");
    assert_eq!(fence.revoked_tuple(), (1, 1));
    let mut newer = episode.source.clone();
    newer.source_generation = 2;
    platform
        .assert_perception_source_live(&scope, &newer, 0)
        .expect("strictly newer source generation can be authorized");
}

#[test]
fn deleting_one_episode_preserves_same_generation_sibling() {
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::in_memory(crate::ProfileId::DesktopMacosEmbeddedSdk)
            .expect("config"),
    )
    .expect("Store");
    let first = episode();
    let mut sibling = episode();
    sibling.episode_id = "episode-sibling".into();
    sibling.input_id = "input-sibling".into();
    sibling.delivery.as_mut().expect("delivery").input_id = sibling.input_id.clone();
    let scope = perception_scope();
    let event_scope = StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul");
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    platform
        .register_perception_source_authorization(
            &scope,
            &first.source,
            first.source_kind,
            first.revoke_epoch,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope.clone(),
            "authorize-siblings".into(),
            now_secs,
        )
        .expect("authorize");
    let (_, first_source) = platform
        .persist_perception_episode(
            first,
            None,
            event_scope.clone(),
            "persist-first".into(),
            now_secs,
        )
        .expect("persist first");
    let (_, sibling_source) = platform
        .persist_perception_episode(
            sibling,
            None,
            event_scope.clone(),
            "persist-sibling".into(),
            now_secs,
        )
        .expect("persist sibling");
    let deletion = platform
        .plan_perception_episode_deletion(&first_source, now_secs + 1)
        .expect("plan deletion")
        .expect("active episode");
    let (fence_mutations, fence_preconditions) = platform
        .plan_perception_source_fence_for_withdrawal(
            std::slice::from_ref(&first_source),
            now_secs + 1,
        )
        .expect("plan fence");
    let mut mutations = deletion.mutations;
    mutations.extend(fence_mutations);
    let mut preconditions = deletion.preconditions;
    preconditions.extend(fence_preconditions);
    let (count_mutations, count_preconditions) = platform
        .plan_perception_source_episode_count_delta(&mutations)
        .expect("plan count");
    mutations.extend(count_mutations);
    preconditions.extend(count_preconditions);
    platform
        .commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget_at(
            StoreMutationBatch {
                transaction_id: "delete-first".into(),
                operation: "perception_episode_forget".into(),
                scope: event_scope,
                mutations,
            },
            &preconditions,
            &deletion.blob_preconditions,
            &platform.current_runtime_budget(now_secs + 1),
            now_secs + 1,
        )
        .expect("delete first");
    assert!(platform
        .assert_perception_episode_replay_allowed(&first_source)
        .is_err());
    platform
        .assert_perception_episode_replay_allowed(&sibling_source)
        .expect("same-generation sibling remains readable");
    platform
        .advance_perception_source_fence(
            &scope,
            &sibling_source.source,
            sibling_source.revoke_epoch,
            StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul"),
            "disable-camera".into(),
            now_secs + 2,
        )
        .expect("disable camera");
    platform
        .assert_perception_episode_replay_allowed(&sibling_source)
        .expect("camera permission withdrawal preserves lawful historical memory");
    assert!(
        platform
            .assert_perception_source_live(
                &scope,
                &sibling_source.source,
                sibling_source.revoke_epoch
            )
            .is_err(),
        "old tuple cannot ingest a new episode after deletion"
    );
}

#[test]
fn source_identity_ban_survives_new_camera_generation() {
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::in_memory(crate::ProfileId::DesktopMacosEmbeddedSdk)
            .expect("config"),
    )
    .expect("Store");
    let episode = episode();
    let source = episode.source_ref().expect("source");
    let scope = perception_scope();
    let event_scope = StoreEventScope::new("agent", "space", "local", "chat").with_subject("soul");
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    platform
        .register_perception_source_authorization(
            &scope,
            &episode.source,
            episode.source_kind,
            episode.revoke_epoch,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope.clone(),
            "ban-authorize".into(),
            now_secs,
        )
        .expect("authorize");
    platform
        .persist_perception_episode(
            episode,
            None,
            event_scope.clone(),
            "ban-persist".into(),
            now_secs,
        )
        .expect("persist");
    let deletion = platform
        .plan_perception_episode_deletion(&source, now_secs + 1)
        .expect("plan deletion")
        .expect("active source");
    let mut mutations = deletion.mutations;
    let mut preconditions = deletion.preconditions;
    let (fence_mutations, fence_preconditions) = platform
        .plan_perception_source_fence_for_withdrawal(std::slice::from_ref(&source), now_secs + 1)
        .expect("plan fence");
    mutations.extend(fence_mutations);
    preconditions.extend(fence_preconditions);
    let (count_mutations, count_preconditions) = platform
        .plan_perception_source_episode_count_delta(&mutations)
        .expect("plan count");
    mutations.extend(count_mutations);
    preconditions.extend(count_preconditions);
    let (ban_mutations, ban_preconditions) = platform
        .plan_perception_source_retention_ban_for_withdrawal(
            std::slice::from_ref(&source),
            PerceptionRetentionCeiling::EphemeralSession,
            now_secs + 1,
        )
        .expect("plan ban");
    mutations.extend(ban_mutations);
    preconditions.extend(ban_preconditions);
    let (auth_mutations, auth_preconditions) = platform
        .plan_perception_source_authorization_downgrade(
            &source,
            PerceptionRetentionCeiling::EphemeralSession,
            now_secs + 1,
        )
        .expect("plan downgrade");
    mutations.extend(auth_mutations);
    preconditions.extend(auth_preconditions);
    platform
        .commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget_at(
            StoreMutationBatch {
                transaction_id: "ban-source".into(),
                operation: "visual_source_forbid".into(),
                scope: event_scope.clone(),
                mutations,
            },
            &preconditions,
            &deletion.blob_preconditions,
            &platform.current_runtime_budget(now_secs + 1),
            now_secs + 1,
        )
        .expect("atomic ban and withdrawal");
    let mut next_generation = source.source.clone();
    next_generation.source_generation += 1;
    assert!(platform
        .register_perception_source_authorization(
            &scope,
            &next_generation,
            PerceptionSourceKind::HostVisualObservation,
            0,
            3,
            PerceptionRetentionCeiling::DurableMedia,
            true,
            event_scope,
            "ban-bypass-attempt".into(),
            now_secs + 2,
        )
        .is_err());
    assert_eq!(
        platform
            .read_perception_source_retention_ban(&scope, &next_generation)
            .expect("read ban")
            .expect("ban persists")
            .retention_ceiling,
        PerceptionRetentionCeiling::EphemeralSession,
    );
}

#[test]
fn replayed_transcript_owner_requires_live_affected_message() {
    use bm_core::memory::*;
    let delta = CanonicalTurnDelta {
        turn_id: "turn-a".into(),
        conversation: ConversationScope {
            channel: "desktop".into(),
            chat_id: "chat".into(),
            conversation_id: Some("conversation".into()),
        },
        subject: "soul".into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "desktop".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("看我")],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("我看见你了"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let key = ConversationKey::from_delta("space", &delta).expect("conversation key");
    let base =
        TranscriptTurnRecord::from_delta(&key, 1, &delta, Vec::new(), 10).expect("Transcript A");
    let source = episode().source_ref().expect("source ref");
    let assistant = base.assistant_messages[0].message.clone();
    let first_affected_assistant_sequence = assistant.sequence;
    let record = base
        .with_perception_source_uses(vec![TranscriptPerceptionSourceUseV1 {
            source: source.clone(),
            first_affected_assistant_sequence,
            delivery: PerceptionReplyEvidenceV1::HostAttested {
                receipt_digest: digest('c'),
            },
        }])
        .expect("visual Transcript A");
    let reference = TranscriptEvidenceRef::from_message(&key, &record, &assistant);
    let owner = PerceptionReplayOwnerV1::TranscriptMessage { reference };
    let address = replay_owner_addresses(&owner, &source)
        .expect("owner address")
        .remove(0);
    let (mut header, _, _) = bm_core::memory::canonical_turn_to_v33_records(
        &record,
        record.sequence,
        1,
        &bm_core::budget::TranscriptGovernanceBudget::for_profile(
            bm_core::feature_gate::ProfileId::DesktopMacosEmbeddedSdk,
        ),
    )
    .expect("v33 turn header");
    let mut state = BackendTransactionState::default();
    state.json.insert(
        address.clone(),
        serde_json::to_value(&header).expect("header JSON"),
    );
    assert!(replay_owner_available_in_state(
        &state,
        &owner,
        &source,
        PerceptionSourceKind::HostVisualObservation,
        None,
    )
    .expect("valid replay owner"));
    assert!(!replay_owner_available_in_state(
        &state,
        &owner,
        &source,
        PerceptionSourceKind::HostVisualObservation,
        Some("relationship:other"),
    )
    .expect("cross-relationship Transcript replay"));
    header.apply_lifecycle_transition(TranscriptLifecycleTransition::DeleteRaw, 11);
    state.json.insert(
        address,
        serde_json::to_value(header).expect("redacted header JSON"),
    );
    assert!(!replay_owner_available_in_state(
        &state,
        &owner,
        &source,
        PerceptionSourceKind::HostVisualObservation,
        None,
    )
    .expect("redacted replay owner"));
}

#[test]
fn cross_relationship_replay_requires_user_scope_long_term_owner() {
    use bm_core::memory::LongTermMemorySourceScope;

    let mut source = episode().source_ref().expect("source ref");
    source.relationship_id = Some("relationship:a".into());
    assert!(replay_relationship_allowed(
        &source,
        Some("relationship:a"),
        None,
    ));
    assert!(!replay_relationship_allowed(
        &source,
        Some("relationship:b"),
        None,
    ));
    assert!(!replay_relationship_allowed(
        &source,
        Some("relationship:b"),
        Some(LongTermMemorySourceScope::Chat),
    ));
    assert!(!replay_relationship_allowed(
        &source,
        Some("relationship:b"),
        Some(LongTermMemorySourceScope::World),
    ));
    assert!(replay_relationship_allowed(
        &source,
        Some("relationship:b"),
        Some(LongTermMemorySourceScope::User),
    ));
}
