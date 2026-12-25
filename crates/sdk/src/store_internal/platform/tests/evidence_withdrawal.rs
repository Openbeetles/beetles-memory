use super::{native_production_profile, StoreBackendConfig};
use crate::{
    MemoryEvidenceDocumentMutation, MemoryIdentity, MemoryRuntime, MemoryScope, MemoryStoreHandle,
    MemoryWriteRequest,
};
use bm_core::memory::*;

const OWNER: &str = "owner-synthetic-evidence";
const AGENT: &str = "agent-synthetic-evidence";
const NOW: u64 = 1_800_000_000;

struct Clock;
impl crate::MemoryClock for Clock {
    fn now_secs(&self) -> u64 {
        NOW
    }
}

fn mount(store: MemoryStoreHandle) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(AGENT, OWNER).unwrap())
        .scope(MemoryScope::new("local", "sensor").unwrap())
        .clock(std::sync::Arc::new(Clock))
        .store(store)
        .build()
        .unwrap()
}

fn seed(rt: &MemoryRuntime) {
    rt.provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
        operation_id: "independent-founding".into(),
        human_actor_subject_id: primary_human_subject_id(OWNER),
        charter: Box::new(
            SubjectSoulFoundingCharterSeedV1 {
                identity_anchor: Some("Independent test subject".into()),
                character_tendencies: vec!["direct".into()],
                priority_constitution: vec!["evidence".into()],
                non_negotiables: vec!["protect private material".into()],
                ..Default::default()
            }
            .canonicalize()
            .unwrap(),
        ),
        source_asserted_at: Some(NOW - 1),
    })
    .unwrap();
}

fn draft(revision: u64) -> GovernedEvidenceDocumentDraft {
    let locator = "opaque://test/reading";
    let group = canonical_recall_evidence_group("observation:reading");
    let body = format!("Synthetic reading {revision}");
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "reading".into(),
        ordinal: 0,
        body: body.clone(),
    }];
    GovernedEvidenceDocumentDraft {
        memory_space_id: default_memory_space_id(OWNER),
        mounted_subject_id: default_agent_subject_id(AGENT),
        document_id: "evidence:reading".into(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: locator.into(),
        content_digest: governed_evidence_document_content_digest(
            locator, &group, None, &body, &chunks,
        ),
        canonical_evidence_group: group,
        evidence_family_group: None,
        source_revision: revision,
        body,
        chunks,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: NOW,
    }
}

fn snapshot(
    rt: &MemoryRuntime,
) -> crate::store_internal::subject_soul::SubjectSoulVerifiedStoreRead {
    let soul = &rt
        .subject_registry()
        .subject(rt.subject_id())
        .unwrap()
        .soul_binding
        .as_ref()
        .unwrap()
        .soul_id;
    rt.config()
        .store_platform
        .as_ref()
        .unwrap()
        .read_verified_subject_soul(
            rt.memory_space_id(),
            soul,
            &SubjectSoulReadRequestV1 {
                target_subject_id: rt.subject_id().into(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            &rt.runtime_budget(),
        )
        .unwrap()
}

#[test]
fn unused_measurements_over_the_lineage_limit_do_not_mutate_an_independent_soul() {
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(native_production_profile()).unwrap(),
    )
    .unwrap();
    let rt = mount(store.clone());
    seed(&rt);
    let before = snapshot(&rt).manifest.unwrap();
    for revision in 1..=SUBJECT_SOUL_MAX_SOURCE_LINEAGE as u64 + 2 {
        let report = rt
            .write(MemoryWriteRequest::GovernedEvidenceDocuments {
                mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                    draft: Box::new(draft(revision)),
                }],
            })
            .unwrap();
        assert_eq!(report.changed, 1);
    }
    drop(rt);
    assert_eq!(snapshot(&mount(store)).manifest.unwrap(), before);
}

#[test]
fn transaction_post_image_checks_the_exact_version_even_after_runtime_validation() {
    use crate::store_internal::{
        schema::{
            subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        },
        transaction::{StoreEngineMutation, StoreTransactionRequest},
    };
    use bm_core::compact_runtime::json::to_value;
    // No client-side document precondition. The engine itself must follow
    // the incoming manifest and compare it to the actual owner under lock.
    for revision in [0, 1, 2] {
        let store = MemoryStoreHandle::open(
            StoreBackendConfig::in_memory(native_production_profile()).unwrap(),
        )
        .unwrap();
        let rt = mount(store);
        seed(&rt);
        for n in 1..=revision {
            rt.write(MemoryWriteRequest::GovernedEvidenceDocuments {
                mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                    draft: Box::new(draft(n)),
                }],
            })
            .unwrap();
        }
        let image = snapshot(&rt);
        let mut head = image.head.unwrap();
        let prior = image.manifest.unwrap();
        let mut manifest = prior.clone();
        let owner = SubjectSoulOwnerV1 {
            subject_id: manifest.subject_id.clone(),
            memory_space_id: manifest.memory_space_id.clone(),
            soul_id: manifest.soul_id.clone(),
        };
        let initial = plan_governed_evidence_document_upsert(None, &draft(1), NOW, 1);
        let document = initial.changed_document().unwrap();
        let dependency = SubjectSoulSourceRefV1::Evidence(
            governed_evidence_source_ref_from_document(document).unwrap(),
        );
        let layer = SubjectSoulOwnedDocumentV1::new(
            &owner,
            manifest.generation,
            None,
            &SubjectSoulManifestAddressV1 {
                namespace: "inner_life".into(),
                physical_key: crate::store_internal::schema::soul_layer::key(
                    &owner,
                    "inner_life",
                    "inner:synthetic",
                )
                .unwrap(),
            },
            &serde_json::json!({"synthetic":true}),
        )
        .unwrap()
        .with_source_lineage(vec![dependency])
        .unwrap();
        manifest.entries.push(SubjectSoulScopeManifestEntryV1 {
            namespace: layer.namespace.clone(),
            physical_key: layer.physical_key.clone(),
            owner_role: SubjectSoulManifestOwnerRoleV1::Private,
            generation: layer.generation,
            revision: None,
            content_digest: layer.content_digest.clone(),
            source_lineage: layer.source_lineage.clone(),
        });
        manifest.entries.sort();
        manifest.refresh_digest().unwrap();
        head.scope_manifest_digest = manifest.closure_digest.clone();
        head.refresh_digest().unwrap();
        let root =
            subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)
                .unwrap();
        let layer_val = to_value(&layer).unwrap();
        let manifest_val = to_value(&manifest).unwrap();
        let head_val = to_value(&head).unwrap();
        let request = StoreTransactionRequest::new(
            "synthetic:late-soul-write",
            vec![],
            vec![
                StoreEngineMutation::PutJson {
                    namespace: layer.namespace.clone(),
                    key: layer.physical_key.clone(),
                    value: layer_val.clone(),
                },
                StoreEngineMutation::PutJson {
                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: root.clone(),
                    value: manifest_val.clone(),
                },
                StoreEngineMutation::PutJson {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                    key: root.clone(),
                    value: head_val.clone(),
                },
            ],
            Some(Box::new(crate::store_internal::StoreMutationBatch {
                transaction_id: "synthetic:late-soul-write".into(),
                operation: "subject_soul.test_late_write".into(),
                scope: crate::store_internal::StoreEventScope::system("subject_soul.test"),
                mutations: vec![
                    crate::store_internal::StoreMutation::put_json(
                        layer.namespace.clone(),
                        layer.physical_key.clone(),
                        layer_val,
                        crate::store_internal::MemoryStoreEventKind::MemoryControl,
                    ),
                    crate::store_internal::StoreMutation::put_json(
                        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                        root.clone(),
                        manifest_val,
                        crate::store_internal::MemoryStoreEventKind::MemoryControl,
                    ),
                    crate::store_internal::StoreMutation::put_json(
                        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                        root,
                        head_val,
                        crate::store_internal::MemoryStoreEventKind::MemoryControl,
                    ),
                ],
            })),
        )
        .authorize_subject_soul(
            crate::store_internal::subject_soul::SubjectSoulStoreMutationAuthority::issue_for_test(
            ),
        );
        let platform = rt.config().store_platform.as_ref().unwrap();
        let admission = platform
            .store_transaction_admission_for_report(&rt.runtime_budget())
            .unwrap();
        let result = platform
            .engine
            .commit_transaction_admitted(&request, &admission);
        let body = platform
            .engine
            .get_json_value(&layer.namespace, &layer.physical_key)
            .unwrap();
        if revision == 1 {
            result.unwrap();
            assert_eq!(body, Some(to_value(&layer).unwrap()));
            assert_eq!(snapshot(&rt).manifest.unwrap(), manifest);
        } else {
            let error = result.unwrap_err();
            assert!(
                error.to_string().contains(if revision == 0 {
                    "missing its exact owner"
                } else {
                    "differs from its document owner"
                }),
                "{error}"
            );
            assert!(body.is_none());
            assert_eq!(snapshot(&rt).manifest.unwrap(), prior);
        }
    }
}
