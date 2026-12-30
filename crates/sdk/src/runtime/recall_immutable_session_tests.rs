#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
pub(super) mod recall_immutable_session_observer_tests {
    use super::super::*;
    use crate::storage::backend::{StorageBackend, StorageSnapshot};
    use crate::storage::transcript_index::{
        CatalogWindowQuery, MessageIndexWindowHit, MessageIndexWindowQuery,
    };
    use crate::storage::types::{
        MemoryStoreEvent, Mutation, StoreSnapshot, WriteBatch, WriteCommitReport, WritePrivilege,
    };
    use crate::storage::MemoryStorage;
    use crate::StoreCapacityBudget;
    use bm_core::memory::validate_memory_facet_posting;

    #[test]
    fn esp_runtime_skill_premises_reject_deep_typed_evidence_participation() {
        assert!(!runtime_skill_deep_premise_sources_allowed(
            ProfileId::EspStandaloneMemory
        ));
        assert!(!runtime_skill_deep_premise_sources_allowed(
            ProfileId::EspEmbeddedSdk
        ));
        assert!(runtime_skill_deep_premise_sources_allowed(
            ProfileId::DesktopMacosDevFull
        ));
    }

    #[derive(Clone, Debug, PartialEq)]
    struct ObservedJsonRead {
        namespace: String,
        key: String,
        value: Option<serde_json::Value>,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct ObservedBlobRead {
        namespace: String,
        key: String,
        value: Option<Vec<u8>>,
    }

    #[derive(Clone, Default)]
    struct RecallReadObservation {
        open_count: usize,
        direct_read_operations: Vec<String>,
        requested_json_keys: BTreeSet<(String, String)>,
        json_reads: Vec<ObservedJsonRead>,
        blob_reads: Vec<ObservedBlobRead>,
    }

    #[derive(Default)]
    struct RecallReadObserverState {
        armed: bool,
        observation: RecallReadObservation,
    }

    pub(in crate::runtime) struct ObservedStoreEngine {
        inner: Arc<dyn StorageBackend>,
        state: Arc<Mutex<RecallReadObserverState>>,
        before_next_commit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl ObservedStoreEngine {
        pub(in crate::runtime) fn new(inner: Arc<dyn StorageBackend>) -> Self {
            Self {
                inner,
                state: Arc::new(Mutex::new(RecallReadObserverState::default())),
                before_next_commit: Mutex::new(None),
            }
        }

        pub(in crate::runtime) fn wrap_platform(
            self: &Arc<Self>,
            base: &StorePlatform,
        ) -> StorePlatform {
            let storage = MemoryStorage::from_backend(
                base.config().clone(),
                base.runtime_budget_authority(),
                Arc::clone(self) as Arc<dyn StorageBackend>,
            );
            let mut platform = StorePlatform::from_storage(storage)
                .expect("observed platform")
                .with_scope(base.event_scope().clone());
            if let Some(root) = base.subject_authority() {
                platform = platform.with_subject_authority(Some(Arc::clone(root)));
            }
            platform
        }

        fn before_next_commit(&self, hook: impl FnOnce() + Send + 'static) {
            let replaced = self
                .before_next_commit
                .lock()
                .expect("commit hook")
                .replace(Box::new(hook));
            assert!(replaced.is_none(), "commit hook already armed");
        }

        fn arm(&self) {
            let mut state = self.state.lock().expect("observer state");
            state.armed = true;
            state.observation = RecallReadObservation::default();
        }

        fn arm_counting(&self) {
            self.arm();
        }

        fn observation(&self) -> RecallReadObservation {
            self.state
                .lock()
                .expect("observer state")
                .observation
                .clone()
        }

        #[cfg(feature = "sqlite-store")]
        pub(in crate::runtime) fn begin_source_read_observation(&self) {
            let mut state = self.state.lock().expect("observer state");
            state.armed = true;
            state.observation = RecallReadObservation::default();
        }

        #[cfg(feature = "sqlite-store")]
        pub(in crate::runtime) fn requested_json_keys(&self) -> BTreeSet<(String, String)> {
            self.state
                .lock()
                .expect("observer state")
                .observation
                .requested_json_keys
                .clone()
        }
    }

    struct ObservedStorageSnapshot<'a> {
        inner: &'a dyn StorageSnapshot,
        state: Arc<Mutex<RecallReadObserverState>>,
    }

    impl StorageSnapshot for ObservedStorageSnapshot<'_> {
        fn get_json(&self, namespace: &str, key: &str) -> Result<Option<serde_json::Value>> {
            let value = self.inner.get_json(namespace, key)?;
            let mut state = self.state.lock().expect("observer state");
            if state.armed {
                state
                    .observation
                    .requested_json_keys
                    .insert((namespace.to_string(), key.to_string()));
                state.observation.json_reads.push(ObservedJsonRead {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                    value: value.clone(),
                });
                state
                    .observation
                    .direct_read_operations
                    .push(format!("get_json_value:{namespace}"));
            }
            Ok(value)
        }

        fn get_json_batch(
            &self,
            namespace: &str,
            keys: &[String],
        ) -> Result<BTreeMap<String, serde_json::Value>> {
            let map = self.inner.get_json_batch(namespace, keys)?;
            let mut state = self.state.lock().expect("observer state");
            if state.armed {
                for key in keys {
                    state
                        .observation
                        .requested_json_keys
                        .insert((namespace.to_string(), key.clone()));
                    state.observation.json_reads.push(ObservedJsonRead {
                        namespace: namespace.to_string(),
                        key: key.clone(),
                        value: map.get(key).cloned(),
                    });
                }
            }
            Ok(map)
        }

        fn list_json_prefix(
            &self,
            namespace: &str,
            prefix: &str,
        ) -> Result<Vec<(String, serde_json::Value)>> {
            let mut state = self.state.lock().expect("observer state");
            if state.armed {
                state
                    .observation
                    .direct_read_operations
                    .push(format!("list_json_keys:{namespace}"));
            }
            drop(state);
            self.inner.list_json_prefix(namespace, prefix)
        }

        fn list_json_range(
            &self,
            namespace: &str,
            start_inclusive: &str,
            end_inclusive: &str,
        ) -> Result<Vec<(String, serde_json::Value)>> {
            let mut state = self.state.lock().expect("observer state");
            if state.armed {
                state
                    .observation
                    .direct_read_operations
                    .push(format!("list_json_range:{namespace}"));
            }
            drop(state);
            self.inner
                .list_json_range(namespace, start_inclusive, end_inclusive)
        }

        fn list_json_keys_prefix_window(
            &self,
            namespace: &str,
            prefix: &str,
            after_key: Option<&str>,
            limit: usize,
        ) -> Result<Vec<String>> {
            self.inner
                .list_json_keys_prefix_window(namespace, prefix, after_key, limit)
        }

        fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
            self.inner.count_json_prefix(namespace, prefix)
        }

        fn query_catalog_window(
            &self,
            query: &CatalogWindowQuery<'_>,
        ) -> Result<Vec<(String, bm_core::memory::ConversationCatalogHead)>> {
            self.inner.query_catalog_window(query)
        }

        fn query_message_index_window(
            &self,
            query: &MessageIndexWindowQuery<'_>,
        ) -> Result<Vec<MessageIndexWindowHit>> {
            self.inner.query_message_index_window(query)
        }

        fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
            let value = self.inner.get_blob(namespace, key)?;
            let mut state = self.state.lock().expect("observer state");
            if state.armed {
                state.observation.blob_reads.push(ObservedBlobRead {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                    value: value.clone(),
                });
            }
            Ok(value)
        }

        fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
            self.inner.list_blob_keys_prefix(namespace, prefix)
        }

        fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
            self.inner.read_events()
        }

        fn export_snapshot(&self) -> Result<StoreSnapshot> {
            self.inner.export_snapshot()
        }

        fn generation(&self) -> Result<u64> {
            self.inner.generation()
        }
    }

    impl StorageBackend for ObservedStoreEngine {
        fn open_report(&self) -> &crate::storage::error::StoreOpenReport {
            self.inner.open_report()
        }

        fn capacity(&self) -> StoreCapacityBudget {
            self.inner.capacity()
        }

        fn with_snapshot(
            &self,
            f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>,
        ) -> Result<()> {
            {
                let mut state = self.state.lock().expect("observer state");
                if state.armed {
                    state.observation.open_count = state.observation.open_count.saturating_add(1);
                }
            }
            let state = Arc::clone(&self.state);
            self.inner.with_snapshot(&mut |snap| {
                let observed = ObservedStorageSnapshot {
                    inner: snap,
                    state: Arc::clone(&state),
                };
                f(&observed)
            })
        }

        fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport> {
            if let Some(hook) = self.before_next_commit.lock().expect("commit hook").take() {
                hook();
            }
            self.inner.commit(batch)
        }

        fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()> {
            self.inner.replace_snapshot(snapshot)
        }
    }

    struct FixedClock;

    impl MemoryClock for FixedClock {
        fn now_secs(&self) -> u64 {
            1_900_000_000
        }
    }

    fn runtime_for_owner(platform: StorePlatform, owner_id: &str) -> MemoryRuntime {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", owner_id).expect("identity"))
            .scope(MemoryScope::new("local", "chat-a").expect("scope"))
            .store(MemoryStoreHandle::from_platform(platform))
            .clock(Arc::new(FixedClock))
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .audit_sink(Arc::new(NoopMemoryAuditSink))
            .build()
            .expect("runtime")
    }

    fn expected_authority_address(platform: &StorePlatform) -> (String, String) {
        let root = platform
            .subject_authority_root("space:owner-default")
            .unwrap()
            .unwrap();
        let _ = root;
        (
            crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE.to_string(),
            crate::runtime::subject_authority_store::subject_authority_key("space:owner-default")
                .expect("subject authority key"),
        )
    }

    fn runtime(platform: StorePlatform) -> MemoryRuntime {
        runtime_for_owner(platform, "owner-default")
    }

    #[test]
    fn long_term_render_closure_rejects_duplicate_missing_extra_and_drift() {
        let profile = test_host_profile();
        let platform = open_test_store_platform(
            crate::StoreBackendConfig::in_memory(profile).expect("store config"),
        )
        .expect("store");
        let runtime = runtime(platform);
        runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![LongTermMemoryDraft {
                        kind: LongTermMemoryKind::Project,
                        topic: "render closure exact sentinel".to_string(),
                        content: "The render closure must bind one decision to one capsule."
                            .to_string(),
                        keywords: vec!["render".to_string(), "closure".to_string()],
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
                        supporting_citations: vec!["evidence:render-closure".to_string()],
                        canonical_entities: Vec::new(),
                        evidence_count: Some(1),
                        observed_at: Some(1_900_000_000),
                        source_revision: Some(1),
                        governed_evidence_refs: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed long-term render closure");
        let lease = runtime
            .acquire_runtime_budget_lease()
            .expect("budget lease");
        let closure = runtime
            .execute_with_runtime_budget_lease(&lease, || {
                runtime.recall_closure_with_feature_flags(
                    MemoryRecallRequest {
                        temporal_operation: crate::MemoryRecallTemporalOperation::Current,
                        query: "render closure exact sentinel".to_string(),
                        limit: 4,
                        structured_query_facets: Vec::new(),
                        tool_registry_refs: Vec::new(),
                    },
                    RecallFeatureFlags::default(),
                    RecallReadPurpose::Query,
                    RuntimeLifecycleTrigger::SdkCall,
                    None,
                    None,
                )
            })
            .expect("materialized closure");
        let canonical = closure.report.delivery_report.clone();
        assert_eq!(canonical.rendered_capsules.len(), 1);
        assert_eq!(canonical.render_decisions.len(), 1);
        validate_materialized_long_term_recall_closure(
            &closure.long_term,
            closure.report.temporal_operation,
            &canonical,
        )
        .expect("canonical render closure");

        let assert_rejected = |delivery: &MemoryRecallDeliveryReport| {
            assert!(validate_materialized_long_term_recall_closure(
                &closure.long_term,
                closure.report.temporal_operation,
                delivery,
            )
            .is_err());
        };

        let mut duplicate_decision = canonical.clone();
        duplicate_decision
            .render_decisions
            .push(duplicate_decision.render_decisions[0].clone());
        assert_rejected(&duplicate_decision);

        let mut missing_decision = canonical.clone();
        missing_decision.render_decisions.clear();
        assert_rejected(&missing_decision);

        let mut duplicate_capsule = canonical.clone();
        duplicate_capsule
            .rendered_capsules
            .push(duplicate_capsule.rendered_capsules[0].clone());
        assert_rejected(&duplicate_capsule);

        let mut missing_capsule = canonical.clone();
        missing_capsule.rendered_capsules.clear();
        assert_rejected(&missing_capsule);

        let mut wrong_candidate = canonical.clone();
        wrong_candidate.rendered_capsules[0].candidate_id = "owner:drift".to_string();
        assert_rejected(&wrong_candidate);

        let mut extra_owner = canonical.clone();
        let mut capsule = extra_owner.rendered_capsules[0].clone();
        capsule.owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "unknown-owner");
        capsule.candidate_id = governed_memory_recall_candidate_id(&capsule.owner_ref);
        extra_owner.rendered_capsules.push(capsule);
        assert_rejected(&extra_owner);
    }

    fn fixture_json<T: serde::de::DeserializeOwned>(
        docs: &BTreeMap<(String, String), serde_json::Value>,
        namespace: &str,
        key: &str,
    ) -> T {
        serde_json::from_value(
            docs.get(&(namespace.to_string(), key.to_string()))
                .unwrap_or_else(|| panic!("fixture JSON missing at {namespace}/{key}"))
                .clone(),
        )
        .unwrap_or_else(|error| panic!("fixture JSON invalid at {namespace}/{key}: {error}"))
    }

    #[cfg(feature = "sqlite-store")]
    fn add_typed_index_fixture_addresses<T: TypedRecallIndex>(
        docs: &BTreeMap<(String, String), serde_json::Value>,
        root_key: String,
        json_addresses: &mut BTreeSet<(String, String)>,
        blob_addresses: &mut BTreeSet<(String, String)>,
    ) {
        let root_address = (T::NAMESPACE.to_string(), root_key.clone());
        json_addresses.insert(root_address.clone());
        let Some(value) = docs.get(&root_address) else {
            return;
        };
        let index = crate::runtime::recall_store::index::decode_typed_recall_index::<T>(
            &root_key,
            value.clone(),
        )
        .expect("typed fixture index");
        for entry in index.entries() {
            let address = (entry.namespace.clone(), entry.key.clone());
            match entry.kind {
                RecallIndexAddressKind::Json => {
                    json_addresses.insert(address);
                }
                RecallIndexAddressKind::Blob => {
                    blob_addresses.insert(address);
                }
            }
        }
    }

    #[cfg(feature = "sqlite-store")]
    struct FixtureRecallScope<'a> {
        memory_space_id: &'a str,
        mounted_subject_id: &'a str,
        channel_id: &'a str,
        chat_id: &'a str,
        conversation_id: &'a str,
        query_facets: &'a [QueryFacet],
        max_facet_owner_docs: usize,
    }

    #[cfg(feature = "sqlite-store")]
    struct FixtureRecallAddresses {
        json: BTreeSet<(String, String)>,
        blobs: BTreeSet<(String, String)>,
    }

    #[cfg(feature = "sqlite-store")]
    fn expected_fixture_recall_addresses(
        snapshot: &StoreSnapshot,
        scope: FixtureRecallScope<'_>,
    ) -> FixtureRecallAddresses {
        let FixtureRecallScope {
            memory_space_id,
            mounted_subject_id,
            channel_id,
            chat_id,
            conversation_id,
            query_facets,
            max_facet_owner_docs,
        } = scope;
        let docs = snapshot
            .json
            .iter()
            .flat_map(|(namespace, entries)| {
                entries
                    .iter()
                    .map(move |(key, value)| ((namespace.clone(), key.clone()), value.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        let mut json_addresses = BTreeSet::new();
        let mut blob_addresses = BTreeSet::new();

        use crate::runtime::recall_store::index::RecallIndexAddressKind::Blob;
        {
            let address = ArchiveRecallAddress::key(
                memory_space_id,
                mounted_subject_id,
                Blob,
                "memory",
                "MEMORY.md",
            )
            .expect("mounted chat archive address");
            add_typed_index_fixture_addresses::<ArchiveRecallAddress>(
                &docs,
                address,
                &mut json_addresses,
                &mut blob_addresses,
            );
        }
        let prefix =
            ArchiveRecallAddress::prefix(memory_space_id, mounted_subject_id, Some("daily"))
                .expect("daily archive fixture scope");
        for (_, key) in docs
            .keys()
            .filter(|(ns, k)| ns == ArchiveRecallAddress::NAMESPACE && k.starts_with(&prefix))
        {
            add_typed_index_fixture_addresses::<ArchiveRecallAddress>(
                &docs,
                key.clone(),
                &mut json_addresses,
                &mut blob_addresses,
            );
        }
        use crate::runtime::transcript_store::keys::{catalog_head_key, catalog_state_key};
        use crate::storage::schema::{
            COMPACTION_CHECKPOINT_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            TRANSCRIPT_CATALOG_STATE_NAMESPACE,
        };
        let conversation =
            ConversationKey::new(memory_space_id, channel_id, conversation_id).unwrap();
        json_addresses.insert((
            TRANSCRIPT_CATALOG_STATE_NAMESPACE.into(),
            catalog_state_key(memory_space_id, mounted_subject_id, Some(channel_id)),
        ));
        json_addresses.insert((
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE.into(),
            catalog_head_key(&conversation, mounted_subject_id),
        ));
        json_addresses.insert((
            COMPACTION_CHECKPOINT_NAMESPACE.into(),
            catalog_head_key(&conversation, mounted_subject_id),
        ));
        add_typed_index_fixture_addresses::<ConversationRecallManifest>(
            &docs,
            ConversationRecallManifest::build(
                1,
                memory_space_id,
                mounted_subject_id,
                channel_id,
                conversation_id,
                0,
                0,
            )
            .expect("conversation fixture root")
            .physical_key,
            &mut json_addresses,
            &mut blob_addresses,
        );
        add_typed_index_fixture_addresses::<ContinuityCapsuleScopeIndex>(
            &docs,
            ContinuityCapsuleScopeIndex::build(
                1,
                memory_space_id,
                mounted_subject_id,
                "chat",
                chat_id,
                std::iter::empty(),
            )
            .expect("continuity fixture root")
            .physical_key,
            &mut json_addresses,
            &mut blob_addresses,
        );
        add_typed_index_fixture_addresses::<ActiveTaskRunByChatIndex>(
            &docs,
            ActiveTaskRunByChatIndex::build(
                1,
                memory_space_id,
                channel_id,
                chat_id,
                std::iter::empty(),
            )
            .expect("task-run fixture root")
            .physical_key,
            &mut json_addresses,
            &mut blob_addresses,
        );
        add_typed_index_fixture_addresses::<TaskLearningByChatIndex>(
            &docs,
            TaskLearningByChatIndex::build(
                1,
                memory_space_id,
                channel_id,
                chat_id,
                std::iter::empty(),
            )
            .expect("task-learning fixture root")
            .physical_key,
            &mut json_addresses,
            &mut blob_addresses,
        );

        let long_term_owner_id = memory_space_id;
        let facet_manifest_key = memory_facet_manifest_key(memory_space_id, long_term_owner_id)
            .expect("long-term facet root key");
        let mut owner_refs_to_materialize = BTreeSet::new();
        if !query_facets.is_empty() {
            json_addresses.insert((
                MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                memory_facet_manifest_key(memory_space_id, mounted_subject_id)
                    .expect("subject facet root key"),
            ));
            if let Some(owner_id) = memory_space_id.strip_prefix("space:") {
                json_addresses.insert((
                    MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                    memory_facet_manifest_key(
                        memory_space_id,
                        &bm_core::memory::system_governor_subject_id(owner_id),
                    )
                    .expect("governor facet root key"),
                ));
            }
            json_addresses.insert((
                MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                facet_manifest_key.clone(),
            ));
            let facet_manifest = fixture_json::<MemoryFacetIndexManifest>(
                &docs,
                MEMORY_FACET_POSTING_NAMESPACE,
                &facet_manifest_key,
            );
            validate_memory_facet_manifest(memory_space_id, long_term_owner_id, &facet_manifest)
                .expect("fixture facet manifest");
            let manifest_posting_keys = facet_manifest
                .posting_revisions
                .iter()
                .map(|posting| posting.posting_key.as_str())
                .collect::<BTreeSet<_>>();
            let mut posting_chain_valid = true;
            for query_facet in query_facets {
                let posting_key =
                    memory_facet_posting_key(memory_space_id, long_term_owner_id, query_facet)
                        .expect("fixture facet posting key");
                json_addresses.insert((
                    MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                    posting_key.clone(),
                ));
                let Some(value) = docs.get(&(
                    MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                    posting_key.clone(),
                )) else {
                    continue;
                };
                let Ok(posting) = serde_json::from_value::<MemoryFacetPostingDoc>(value.clone())
                else {
                    posting_chain_valid = false;
                    continue;
                };
                if !manifest_posting_keys.contains(posting_key.as_str())
                    || posting.posting_key != posting_key
                    || validate_memory_facet_posting(
                        memory_space_id,
                        long_term_owner_id,
                        &facet_manifest,
                        &posting,
                    )
                    .is_err()
                {
                    posting_chain_valid = false;
                    continue;
                }
                owner_refs_to_materialize.extend(
                    posting
                        .owner_versions
                        .into_iter()
                        .map(|version| version.owner_ref),
                );
            }
            assert!(
                posting_chain_valid
                    && owner_refs_to_materialize.len() <= max_facet_owner_docs.max(1),
                "fixture facet posting chain must pass the production admission path"
            );
            for owner_ref in &owner_refs_to_materialize {
                let owner_key = scoped_memory_facet_owner_storage_key(
                    memory_space_id,
                    long_term_owner_id,
                    owner_ref,
                )
                .expect("fixture facet owner key");
                json_addresses.insert((MEMORY_FACET_INDEX_NAMESPACE.to_string(), owner_key));
            }
        }

        let graph_manifest_key =
            memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id);
        let graph_manifest_address = (
            MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
            graph_manifest_key.clone(),
        );
        json_addresses.insert(graph_manifest_address.clone());
        if let Some(value) = docs.get(&graph_manifest_address) {
            let graph_manifest = serde_json::from_value::<MemoryGraphScopeManifest>(value.clone())
                .expect("fixture graph manifest");
            assert!(
                validate_memory_graph_scope_manifest(&graph_manifest).verified,
                "fixture graph manifest must be canonical"
            );
            for dependency in &graph_manifest.recall_indexes {
                json_addresses.insert((
                    MEMORY_GRAPH_INDEX_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                ));
            }
            for dependency in &graph_manifest.node_memberships {
                json_addresses.insert((
                    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                ));
            }
            for dependency in &graph_manifest.edge_memberships {
                json_addresses.insert((
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                ));
            }
            for dependency in &graph_manifest.backlink_memberships {
                json_addresses.insert((
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                ));
            }
            json_addresses.insert((
                MEMORY_GRAPH_REVISION_NAMESPACE.to_string(),
                graph_manifest.revision.storage_key.clone(),
            ));

            let node_memberships = graph_manifest
                .node_memberships
                .iter()
                .map(|dependency| {
                    fixture_json::<MemoryGraphNodeMembership>(
                        &docs,
                        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
                        &dependency.storage_key,
                    )
                })
                .collect::<Vec<_>>();
            for membership in &node_memberships {
                json_addresses.insert((
                    MEMORY_GRAPH_NODE_NAMESPACE.to_string(),
                    membership.document_key.clone(),
                ));
            }
            for dependency in &graph_manifest.edge_memberships {
                let membership = fixture_json::<MemoryGraphEdgeMembership>(
                    &docs,
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
                    &dependency.storage_key,
                );
                json_addresses.insert((
                    MEMORY_GRAPH_EDGE_NAMESPACE.to_string(),
                    membership.document_key,
                ));
            }
            for dependency in &graph_manifest.backlink_memberships {
                let membership = fixture_json::<MemoryGraphBacklinkMembership>(
                    &docs,
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                    &dependency.storage_key,
                );
                json_addresses.insert((
                    MEMORY_GRAPH_BACKLINK_NAMESPACE.to_string(),
                    membership.document_key,
                ));
            }

            json_addresses.insert((
                MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                facet_manifest_key.clone(),
            ));
            let facet_manifest = fixture_json::<MemoryFacetIndexManifest>(
                &docs,
                MEMORY_FACET_POSTING_NAMESPACE,
                &facet_manifest_key,
            );
            validate_memory_facet_manifest(memory_space_id, long_term_owner_id, &facet_manifest)
                .expect("fixture facet manifest");
            for membership in &node_memberships {
                let owner_key = scoped_memory_facet_owner_storage_key(
                    memory_space_id,
                    long_term_owner_id,
                    &membership.owner_ref,
                )
                .expect("fixture graph facet owner key");
                json_addresses
                    .insert((MEMORY_FACET_INDEX_NAMESPACE.to_string(), owner_key.clone()));
                let owner = fixture_json::<MemoryFacetIndexDoc>(
                    &docs,
                    MEMORY_FACET_INDEX_NAMESPACE,
                    &owner_key,
                );
                let version = facet_manifest
                    .owner_versions
                    .iter()
                    .find(|version| version.owner_ref == owner.owner_ref)
                    .expect("fixture graph facet owner version");
                if owner.memory_space_id == memory_space_id
                    && owner
                        .subject_ids
                        .iter()
                        .any(|subject_id| subject_id == long_term_owner_id)
                    && owner.status == MemoryFacetStatus::Active
                    && owner.owner_revision == version.owner_revision
                    && owner.facet_index_revision == version.facet_index_revision
                {
                    owner_refs_to_materialize.insert(owner.owner_ref);
                }
            }
        }

        let long_term_scope_key =
            long_term_version_scope_manifest_key(memory_space_id, long_term_owner_id)
                .expect("long-term fixture root key");
        for owner_ref in owner_refs_to_materialize {
            assert_eq!(
                owner_ref.owner_plane,
                GovernedMemoryOwnerPlane::LongTerm,
                "fixture graph owner must use the typed LongTerm plane"
            );
            json_addresses.insert((
                crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                    .to_string(),
                long_term_scope_key.clone(),
            ));
            let root = fixture_json::<LongTermMemoryVersionScopeManifest>(
                &docs,
                crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                &long_term_scope_key,
            );
            let head_binding = root
                .head_bindings
                .iter()
                .find(|binding| binding.owner_ref == owner_ref)
                .expect("fixture head binding");
            json_addresses.insert((
                crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                head_binding.head_physical_key.clone(),
            ));
            let head = fixture_json::<LongTermMemoryHeadManifest>(
                &docs,
                crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &head_binding.head_physical_key,
            );
            for retained in &head.retained_revision_digests {
                json_addresses.insert((
                    crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                    long_term_version_material_key(
                        memory_space_id,
                        long_term_owner_id,
                        &owner_ref,
                        retained.owner_revision,
                    )
                    .expect("fixture material key"),
                ));
            }
            assert!(
                root.transition_bindings.is_empty(),
                "the revision-one fixture must not silently expand into control dependencies"
            );
        }

        FixtureRecallAddresses {
            json: json_addresses,
            blobs: blob_addresses,
        }
    }

    fn expected_historical_long_term_addresses(
        json_docs: &[(String, String, serde_json::Value)],
        memory_space_id: &str,
        long_term_owner_id: &str,
    ) -> BTreeSet<(String, String)> {
        let docs = json_docs
            .iter()
            .map(|(namespace, key, value)| ((namespace.clone(), key.clone()), value.clone()))
            .collect::<BTreeMap<_, _>>();
        let root_key = long_term_version_scope_manifest_key(memory_space_id, long_term_owner_id)
            .expect("historical long-term root key");
        let root_address = (
            crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            root_key.clone(),
        );
        let mut addresses = BTreeSet::from([root_address]);
        let root = fixture_json::<LongTermMemoryVersionScopeManifest>(
            &docs,
            crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &root_key,
        );
        for binding in &root.head_bindings {
            addresses.insert((
                crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                binding.head_physical_key.clone(),
            ));
            let head = fixture_json::<LongTermMemoryHeadManifest>(
                &docs,
                crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &binding.head_physical_key,
            );
            for retained in &head.retained_revision_digests {
                addresses.insert((
                    crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                    long_term_version_material_key(
                        memory_space_id,
                        long_term_owner_id,
                        &binding.owner_ref,
                        retained.owner_revision,
                    )
                    .expect("historical material key"),
                ));
            }
        }
        addresses.extend(root.transition_bindings.iter().map(|binding| {
            (
                LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                binding.control_revision_physical_key.clone(),
            )
        }));
        addresses
    }

    fn expected_procedural_validity_addresses(
        memory_space_id: &str,
        mounted_subject_id: &str,
    ) -> BTreeSet<(String, String)> {
        let scope = bm_core::memory::ProceduralSubjectScopeV1 {
            memory_space_id: memory_space_id.into(),
            mounted_subject_id: mounted_subject_id.into(),
        };
        [
            (
                crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                scope.root_key().unwrap(),
            ),
            (
                crate::runtime::recall_store::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE.into(),
                bm_core::memory::ProceduralSubjectInitializationV1::key(&scope).unwrap(),
            ),
        ]
        .into_iter()
        .collect()
    }

    fn observed_esp_test_store() -> StorePlatform {
        struct FirmwareHeap;
        impl bm_core::resource::RuntimeResourceProbe for FirmwareHeap {
            fn probe(
                &self,
                now: u64,
            ) -> bm_core::Result<bm_core::resource::RuntimeResourceObservation> {
                use bm_core::resource::{
                    RuntimeResourceObservation, RuntimeResourceUnavailableReason,
                };
                let mut sample = RuntimeResourceObservation::unavailable(
                    now,
                    RuntimeResourceUnavailableReason::ProbeNotConfigured,
                );
                sample.ttl_ms = 120_000;
                sample.pressure = PressureLevel::Normal;
                sample.unavailable_reason = None;
                sample.internal_heap_free_bytes = Some(448 * 1024);
                sample.internal_heap_minimum_free_bytes = Some(384 * 1024);
                sample.internal_heap_largest_block_bytes = Some(416 * 1024);
                sample.psram_total_bytes = Some(8 * 1024 * 1024);
                sample.psram_free_bytes = Some(6 * 1024 * 1024);
                sample.psram_largest_block_bytes = Some(4 * 1024 * 1024);
                Ok(sample)
            }
        }
        let profile = ProfileId::EspStandaloneMemory;
        StorePlatform::open_with_firmware_resource_probe(
            crate::StoreBackendConfig::in_memory(profile).expect("store config"),
            Some(Arc::new(FirmwareHeap)),
        )
        .expect("store")
    }

    #[cfg(feature = "sqlite-store")]
    #[test]
    fn production_recall_uses_one_session_and_receipt_from_exact_known_key_reads() {
        struct FixtureDirectory(std::path::PathBuf);
        impl Drop for FixtureDirectory {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).expect("remove isolated recall store");
            }
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = FixtureDirectory(std::env::temp_dir().join(format!(
            "bm-immutable-recall-{}-{nonce}",
            std::process::id()
        )));
        std::fs::create_dir(&root.0).unwrap();
        let platform = open_test_store_platform(
            crate::StoreBackendConfig::sqlite(root.0.join("memory.sqlite3"), test_host_profile())
                .expect("indexed host store config"),
        )
        .expect("host store for the multi-owner closure");
        let seed_runtime = runtime(platform.clone());
        seed_runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![LongTermMemoryDraft {
                        kind: LongTermMemoryKind::Project,
                        topic: "immutable receipt owner".to_string(),
                        content: "Recall must consume one exact immutable read transcript."
                            .to_string(),
                        keywords: vec!["immutable".to_string(), "receipt".to_string()],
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
                        supporting_citations: vec!["evidence:immutable-receipt".to_string()],
                        canonical_entities: Vec::new(),
                        evidence_count: Some(1),
                        observed_at: Some(1_900_000_000),
                        source_revision: Some(1),
                        governed_evidence_refs: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed governed owner");
        let procedural_write = seed_runtime
            .seed_runtime_skills_for_replay(
                vec![GovernedRuntimeSkillWriteInput {
                    write: RuntimeSkillWrite {
                        name: "immutable_receipt_guard".to_string(),
                        topic: "immutable receipt owner".to_string(),
                        title: "Verify immutable recall receipt".to_string(),
                        summary: "Verify the exact owner closure before delivery.".to_string(),
                        content: "1. open one immutable session\n2. read exact owner keys\n3. verify the receipt"
                            .to_string(),
                        citations: vec!["observer fixture".to_string()],
                        source_chat_id: Some("chat-a".to_string()),
                        observed_at: 1_900_000_000,
                    },
                    creation_ref: RuntimeSkillCreationRef::ReplayPromotion {
                        candidate_ref: "test:immutable-receipt-guard".to_string(),
                        verification_receipt_digest: format!("sha256:{}", "a".repeat(64)),
                    },
                    privacy_class: MemoryPrivacyClass::SharedWithSubject,
                }],
                RuntimeSkillOwningScope::Subject {
                    mounted_subject_id: "agent:agent-main".to_string(),
                },
            )
            .expect("seed typed RuntimeSkill owner");
        assert!(procedural_write.accepted);
        assert_eq!(procedural_write.changed, 1);
        platform
            .initialize_subject_registry(
                bm_core::memory::SubjectRegistry::single_agent_default("other-owner", "agent-main")
                    .unwrap(),
            )
            .unwrap();
        let cross_space_runtime = runtime_for_owner(platform.clone(), "other-owner");
        let cross_space_write = cross_space_runtime
            .seed_runtime_skills_for_replay(
                vec![GovernedRuntimeSkillWriteInput {
                    write: RuntimeSkillWrite {
                        name: "cross_space_only_guard".to_string(),
                        topic: "cross space only sentinel".to_string(),
                        title: "Never cross memory spaces".to_string(),
                        summary: "This procedure belongs to a different memory space.".to_string(),
                        content: "1. bind the owner memory space\n2. reject every foreign scope\n3. verify exact-zero delivery"
                            .to_string(),
                        citations: vec!["observer cross-space fixture".to_string()],
                        source_chat_id: Some("chat-a".to_string()),
                        observed_at: 1_900_000_000,
                    },
                    creation_ref: RuntimeSkillCreationRef::ReplayPromotion {
                        candidate_ref: "test:cross-space-only-guard".to_string(),
                        verification_receipt_digest: format!("sha256:{}", "b".repeat(64)),
                    },
                    privacy_class: MemoryPrivacyClass::SharedWithSubject,
                }],
                RuntimeSkillOwningScope::Subject {
                    mounted_subject_id: "agent:agent-main".to_string(),
                },
            )
            .expect("seed cross-space RuntimeSkill owner");
        assert!(cross_space_write.accepted);
        assert_eq!(cross_space_write.changed, 1);
        let owner = platform
            .memory_space_long_term_memory_read_store("space:owner-default")
            .expect("long-term store")
            .list(8)
            .expect("owners")
            .into_iter()
            .next()
            .expect("seeded owner");
        let fixture_snapshot = platform.export_store_snapshot().expect("fixture snapshot");
        let fixture_budget = seed_runtime.runtime_budget();
        let fixture_query_facets = parse_runtime_query_facets(
            "immutable receipt owner",
            &[],
            fixture_budget.facet_recall_budget.max_query_facets,
        )
        .expect("fixture query facets");
        let mut expected_addresses = expected_fixture_recall_addresses(
            &fixture_snapshot,
            FixtureRecallScope {
                memory_space_id: "space:owner-default",
                mounted_subject_id: "agent:agent-main",
                channel_id: "local",
                chat_id: "chat-a",
                conversation_id: "chat-a",
                query_facets: &fixture_query_facets,
                max_facet_owner_docs: fixture_budget.facet_recall_budget.max_facet_index_docs_read,
            },
        );
        expected_addresses
            .json
            .insert(expected_authority_address(&platform));
        let mut expected_runtime_skill_addresses = BTreeSet::new();
        expected_addresses
            .json
            .extend(expected_procedural_validity_addresses(
                "space:owner-default",
                "agent:agent-main",
            ));
        expected_addresses.json.insert((
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            agent_tool_experience_scope_manifest_key(
                "space:owner-default",
                &AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: "agent:agent-main".to_string(),
                },
            )
            .expect("exact subject experience root"),
        ));
        for owning_scope in [
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: "agent:agent-main".to_string(),
            },
            RuntimeSkillOwningScope::SharedProgram,
        ] {
            let manifest_key =
                runtime_skill_scope_manifest_key("space:owner-default", &owning_scope)
                    .expect("runtime skill scope manifest key");
            expected_addresses.json.insert((
                crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            ));
            expected_runtime_skill_addresses.insert((
                crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            ));
            if let Some(manifest_value) = fixture_snapshot
                .json
                .get(crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE)
                .and_then(|entries| entries.get(&manifest_key))
            {
                let manifest =
                    serde_json::from_value::<RuntimeSkillScopeManifest>(manifest_value.clone())
                        .expect("runtime skill scope manifest fixture");
                for binding in manifest.owner_bindings {
                    let address = (
                        crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                        binding.owner_physical_key,
                    );
                    expected_addresses.json.insert(address.clone());
                    expected_runtime_skill_addresses.insert(address);
                }
            }
        }
        let mut forbidden_cross_space_runtime_skill_addresses = BTreeSet::new();
        for owning_scope in [
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: "agent:agent-main".to_string(),
            },
            RuntimeSkillOwningScope::SharedProgram,
        ] {
            let manifest_required =
                matches!(&owning_scope, RuntimeSkillOwningScope::Subject { .. });
            let manifest_key = runtime_skill_scope_manifest_key("space:other-owner", &owning_scope)
                .expect("cross-space RuntimeSkill scope manifest key");
            forbidden_cross_space_runtime_skill_addresses.insert((
                crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            ));
            let manifest_value = fixture_snapshot
                .json
                .get(crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE)
                .and_then(|entries| entries.get(&manifest_key));
            if manifest_required {
                assert!(
                    manifest_value.is_some(),
                    "cross-space Subject manifest must exist after the accepted write"
                );
            }
            if let Some(manifest_value) = manifest_value {
                let manifest =
                    serde_json::from_value::<RuntimeSkillScopeManifest>(manifest_value.clone())
                        .expect("cross-space RuntimeSkill scope manifest fixture");
                if manifest_required {
                    assert_eq!(manifest.owner_count, 1);
                    assert_eq!(manifest.owner_bindings.len(), 1);
                }
                for binding in manifest.owner_bindings {
                    let owner_value = fixture_snapshot
                        .json
                        .get(crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE)
                        .and_then(|entries| entries.get(&binding.owner_physical_key))
                        .expect("cross-space RuntimeSkill owner fixture");
                    let owner =
                        serde_json::from_value::<RuntimeSkillOwnerRecord>(owner_value.clone())
                            .expect("cross-space typed RuntimeSkill owner");
                    assert_eq!(owner.memory_space_id, "space:other-owner");
                    assert_eq!(owner.owning_scope, owning_scope);
                    assert_eq!(owner.procedural_content.topic, "cross space only sentinel");
                    forbidden_cross_space_runtime_skill_addresses.insert((
                        crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                        binding.owner_physical_key,
                    ));
                }
            }
        }
        assert!(
            expected_addresses.blobs.is_empty(),
            "this fixture must remain JSON-only"
        );

        let observer = Arc::new(ObservedStoreEngine::new(platform.storage().backend()));
        let observed_platform = observer.wrap_platform(&platform);
        let observed_runtime = runtime(observed_platform);
        observer.arm();

        let recall = observed_runtime
            .recall(MemoryRecallRequest {
                temporal_operation: crate::MemoryRecallTemporalOperation::Current,
                query: "immutable receipt owner".to_string(),
                limit: 4,
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect("production recall");
        assert!(recall.store_snapshot_consistent);
        assert!(
            recall
                .procedural_delivery_reports
                .iter()
                .any(|report| report.selected),
            "{:?}",
            recall.procedural_delivery_reports
        );

        let observation = observer.observation();
        assert!(observation.open_count >= 1);
        let actual_json_addresses = observation
            .json_reads
            .iter()
            .map(|read| (read.namespace.clone(), read.key.clone()))
            .collect::<BTreeSet<_>>();
        let actual_blob_addresses = observation
            .blob_reads
            .iter()
            .map(|read| (read.namespace.clone(), read.key.clone()))
            .collect::<BTreeSet<_>>();
        assert_eq!(actual_json_addresses, expected_addresses.json);
        assert_eq!(actual_blob_addresses, expected_addresses.blobs);
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner.id.clone());
        for required in [
            (
                crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                    .to_string(),
                long_term_version_scope_manifest_key("space:owner-default", "space:owner-default")
                    .expect("scope manifest key"),
            ),
            (
                crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                long_term_version_head_key(
                    "space:owner-default",
                    "space:owner-default",
                    &owner_ref,
                )
                .expect("head key"),
            ),
            (
                crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                long_term_version_material_key(
                    "space:owner-default",
                    "space:owner-default",
                    &owner_ref,
                    owner.owner_revision,
                )
                .expect("material key"),
            ),
            (
                MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                memory_facet_manifest_key("space:owner-default", "space:owner-default")
                    .expect("facet manifest key"),
            ),
            (
                MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                scoped_memory_facet_owner_storage_key(
                    "space:owner-default",
                    "space:owner-default",
                    &owner_ref,
                )
                .expect("facet owner key"),
            ),
        ] {
            assert!(
                actual_json_addresses.contains(&required),
                "required known-key read missing: {required:?}"
            );
        }

        // Projection must recheck its authority immediately before delivery.
        // Account for the separate live conversation and task context explicitly.
        observer.arm_counting();
        let projection = observed_runtime
            .project(MemoryProjectionRequest {
                binding: bm_core::memory::ProceduralProjectionBindingV1::Preview,
                temporal_operation: crate::MemoryRecallTemporalOperation::Current,
                user_query: "immutable receipt owner".to_string(),
                system_max_len: 4096,
                recent_messages_limit: 8,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect("production projection");
        assert!(projection
            .report()
            .procedural_delivery_reports()
            .iter()
            .any(|report| report.selected));
        assert!(projection.report().audit().delivery_digest_verified);
        let projected = observer.observation();
        assert!(projected.open_count >= 1);
        for governed_namespace in [
            crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE,
            crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            MEMORY_FACET_INDEX_NAMESPACE,
            MEMORY_FACET_POSTING_NAMESPACE,
        ] {
            let list_op = format!("list_json_keys:{governed_namespace}");
            assert!(
                projected
                    .direct_read_operations
                    .iter()
                    .all(|operation| operation != &list_op),
                "projection scanned a governed owner namespace outside exact keys: {:?}",
                projected.direct_read_operations
            );
        }

        observer.arm();
        let cross_space_recall = observed_runtime
            .recall(MemoryRecallRequest {
                temporal_operation: crate::MemoryRecallTemporalOperation::Current,
                query: "cross space only sentinel".to_string(),
                limit: 4,
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect("cross-space exclusion recall");
        assert!(
            cross_space_recall
                .procedural_delivery_reports
                .iter()
                .all(|report| !report.selected),
            "a RuntimeSkill from another memory space must produce exact-zero delivery"
        );
        let excluded = observer.observation();
        assert!(excluded.open_count >= 1);
        let excluded_json_addresses = excluded
            .json_reads
            .iter()
            .map(|read| (read.namespace.clone(), read.key.clone()))
            .collect::<BTreeSet<_>>();
        let excluded_runtime_skill_addresses = excluded_json_addresses
            .iter()
            .filter(|(namespace, _)| {
                namespace == crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
                    || namespace == crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE
            })
            .cloned()
            .collect::<BTreeSet<_>>();
        assert_eq!(
            excluded_runtime_skill_addresses, expected_runtime_skill_addresses,
            "cross-space recall may read only the current memory-space RuntimeSkill closure"
        );
        assert!(
            forbidden_cross_space_runtime_skill_addresses
                .is_disjoint(&excluded_runtime_skill_addresses),
            "cross-space RuntimeSkill manifests and owners must remain unread"
        );

        let subject_manifest_key = runtime_skill_scope_manifest_key(
            "space:owner-default",
            &RuntimeSkillOwningScope::Subject {
                mounted_subject_id: "agent:agent-main".to_string(),
            },
        )
        .expect("subject RuntimeSkill manifest key");
        let mut malformed_manifest = platform
            .storage()
            .get_json(
                crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                &subject_manifest_key,
            )
            .expect("read subject RuntimeSkill manifest")
            .expect("subject RuntimeSkill manifest exists");
        malformed_manifest["owner_count"] = serde_json::json!(2);
        platform
            .storage()
            .commit(
                WriteBatch::new("corrupt-runtime-skill-manifest")
                    .with_privilege(WritePrivilege::Standard)
                    .with_mutation(Mutation::PutJson {
                        namespace:
                            crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
                                .to_string(),
                        key: subject_manifest_key,
                        value: malformed_manifest,
                    }),
            )
            .expect("corrupt RuntimeSkill manifest fixture");

        observer.arm();
        let malformed_error = observed_runtime
            .recall(MemoryRecallRequest {
                temporal_operation: crate::MemoryRecallTemporalOperation::Current,
                query: "immutable receipt owner".to_string(),
                limit: 4,
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect_err("malformed RuntimeSkill manifest must fail without a receipt");
        assert_eq!(malformed_error.stage(), "recall_runtime_skill_scope");
        let malformed = observer.observation();
        assert!(malformed.open_count >= 1);
    }

    #[test]
    fn procedural_projection_adds_zero_soul_owner_reads() {
        let platform = observed_esp_test_store();
        let observer = Arc::new(ObservedStoreEngine::new(platform.storage().backend()));
        let observed_platform = observer.wrap_platform(&platform);
        let runtime = runtime(observed_platform);
        let request = || MemoryProjectionRequest {
            binding: bm_core::memory::ProceduralProjectionBindingV1::Preview,
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "soul read delta procedural guard".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        };

        observer.arm_counting();
        let baseline = runtime.project(request()).expect("baseline projection");
        assert!(baseline.report().procedural_delivery_reports().is_empty());
        let baseline_observation = observer.observation();

        let write = runtime
            .seed_runtime_skills_for_replay(
                vec![GovernedRuntimeSkillWriteInput {
                    write: RuntimeSkillWrite {
                        name: "soul_read_delta_guard".to_string(),
                        topic: "soul read delta procedural guard".to_string(),
                        title: "Soul read delta guard".to_string(),
                        summary: "Projection must not add Soul owner reads.".to_string(),
                        content: "1. bind the governed procedure\n2. preserve zero Soul read delta"
                            .to_string(),
                        citations: vec!["observer fixture".to_string()],
                        source_chat_id: Some("chat-a".to_string()),
                        observed_at: 1_900_000_000,
                    },
                    creation_ref: RuntimeSkillCreationRef::ReplayPromotion {
                        candidate_ref: "test:soul-read-delta-guard".to_string(),
                        verification_receipt_digest: format!("sha256:{}", "c".repeat(64)),
                    },
                    privacy_class: MemoryPrivacyClass::SharedWithSubject,
                }],
                RuntimeSkillOwningScope::Subject {
                    mounted_subject_id: "agent:agent-main".to_string(),
                },
            )
            .expect("seed Soul read delta procedure");
        assert!(write.accepted, "{write:#?}");

        observer.arm_counting();
        let procedural = runtime.project(request()).expect("procedural projection");
        assert_eq!(
            procedural
                .report()
                .procedural_delivery_reports()
                .iter()
                .filter(|report| report.rendered)
                .count(),
            1
        );
        let procedural_observation = observer.observation();
        let baseline_soul_reads = baseline_observation
            .json_reads
            .iter()
            .filter(|read| is_subject_soul_protected_json_namespace(&read.namespace))
            .cloned()
            .collect::<Vec<_>>();
        let procedural_soul_reads = procedural_observation
            .json_reads
            .iter()
            .filter(|read| is_subject_soul_protected_json_namespace(&read.namespace))
            .cloned()
            .collect::<Vec<_>>();
        assert!(
            !baseline_soul_reads.is_empty(),
            "Soul read delta evidence must include the typed immutable-session root probes: {:#?}",
            baseline_observation.json_reads
        );
        assert_eq!(procedural_soul_reads, baseline_soul_reads);
        assert_eq!(
            procedural_observation.direct_read_operations,
            baseline_observation.direct_read_operations
        );
    }

    #[test]
    fn relationship_source_successor_between_archive_plan_and_commit_rejects_all_archive_effects() {
        fn relationship_runtime(
            platform: StorePlatform,
            owner: &str,
            agent: &str,
            relationship_id: &str,
        ) -> MemoryRuntime {
            let registry = SubjectRegistry::single_agent_default(owner, agent).expect("registry");
            let mounted = default_agent_subject_id(agent);
            let human = bm_core::memory::primary_human_subject_id(owner);
            let mut graph =
                SubjectRelationshipGraph::single_agent_default(&registry).expect("graph");
            for edge in &mut graph.edges {
                if (edge.from_subject_id == mounted && edge.to_subject_id == human)
                    || (edge.from_subject_id == human && edge.to_subject_id == mounted)
                {
                    edge.relationship_id = Some(relationship_id.to_string());
                }
            }
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new(agent, owner).expect("identity"))
                .scope(MemoryScope::new("local", "chat-1").expect("scope"))
                .store(MemoryStoreHandle::from_platform(platform))
                .clock(Arc::new(FixedClock))
                .subject_registry(registry)
                .subject_relationship_graph(graph)
                .scoped_runtime(SubjectScopedRuntime {
                    memory_space_id: default_memory_space_id(owner),
                    mounted_subject_id: mounted.clone(),
                    actor_subject_id: mounted,
                    agent_id: agent.to_string(),
                    relationship_scope: Some(bm_core::memory::RelationshipScope {
                        relationship_id: relationship_id.to_string(),
                        channel: "local".to_string(),
                        conversation_id: Some("chat-1".to_string()),
                    }),
                    projection_policy: "subject_aware_default".to_string(),
                    write_policy: "subject_candidate_then_space_governance".to_string(),
                })
                .build()
                .expect("relationship runtime")
        }

        fn relationship_clauses(
            repair_commitments: Vec<String>,
        ) -> bm_core::memory::RelationshipSourceClausesV1 {
            bm_core::memory::RelationshipSourceClausesV1 {
                disclosure_ceiling:
                    bm_core::memory::RelationshipDisclosureCeilingV1::GovernedSummary,
                access_constraints: vec![
                    bm_core::memory::RelationshipAccessConstraintV1::NoPrivateRaw,
                    bm_core::memory::RelationshipAccessConstraintV1::GovernedDisclosureOnly,
                ],
                truth_commitments: vec!["state uncertainty".to_string()],
                mutual_boundary_commitments: vec!["respect explicit refusal".to_string()],
                repair_commitments,
            }
        }

        let owner = "owner-archive-race";
        let agent = "agent-main";
        let relationship_id = "relationship:archive-race";
        let profile = test_host_profile();
        let base_platform = open_test_store_platform(
            crate::StoreBackendConfig::in_memory(profile).expect("store config"),
        )
        .expect("store");
        let setup_runtime =
            relationship_runtime(base_platform.clone(), owner, agent, relationship_id);
        setup_runtime
            .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
                operation_id: "archive-race-founding".to_string(),
                human_actor_subject_id: bm_core::memory::primary_human_subject_id(owner),
                charter: Box::new(
                    bm_core::memory::SubjectSoulFoundingCharterSeedV1 {
                        identity_anchor: Some("archive race subject".to_string()),
                        character_tendencies: vec!["evidence before mutation".to_string()],
                        priority_constitution: vec!["preserve four-root CAS".to_string()],
                        non_negotiables: vec!["never archive across a stale source".to_string()],
                        default_response_mode: None,
                        default_initiative_posture: None,
                        default_relationship_posture: None,
                        boundary_doctrine: None,
                        truth_seeking_commitment: None,
                        self_preservation_doctrine: None,
                        repair_doctrine: None,
                        change_principle: None,
                    }
                    .canonicalize()
                    .expect("canonical founding charter"),
                ),
                source_asserted_at: Some(1_700_000_000),
            })
            .expect("active Soul");
        let mounted = default_agent_subject_id(agent);
        let human = bm_core::memory::primary_human_subject_id(owner);
        setup_runtime
            .control_relationship_source(RelationshipSourceControlIntentV1 {
                operation_id: "archive-race-source-v1".to_string(),
                memory_space_id: setup_runtime.memory_space_id().to_string(),
                relationship_id: relationship_id.to_string(),
                mounted_subject_id: mounted.clone(),
                counterparty_subject_ids: vec![human.clone()],
                expected_state: setup_runtime
                    .relationship_source_pristine_expected_state(relationship_id)
                    .expect("pristine relationship source"),
                authority: RelationshipSourceControlAuthorityV1::HumanUser {
                    actor_subject_id: human.clone(),
                },
                action: bm_core::memory::RelationshipSourceControlIntentActionV1::Create {
                    clauses: relationship_clauses(vec!["repair before escalation".to_string()]),
                    source_asserted_at: Some(1_700_000_000),
                    evidence_digest: "a".repeat(64),
                },
            })
            .expect("relationship source v1 with active Soul projection");

        let source_v1 = setup_runtime
            .read_relationship_source(RelationshipSourceReadRequestV1 {
                memory_space_id: setup_runtime.memory_space_id().to_string(),
                relationship_id: relationship_id.to_string(),
                mounted_subject_id: mounted.clone(),
                selector: RelationshipSourceReadSelectorV1::Current,
            })
            .expect("relationship source v1");
        let soul_current = setup_runtime
            .read_subject_soul(SubjectSoulReadRequestV1 {
                target_subject_id: mounted.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            })
            .expect("active Soul before archive planning");
        let SubjectSoulReadOutcomeV1::Verified { view: soul_current } = soul_current else {
            panic!("active Soul must be verified")
        };
        let archive_expected = SubjectSoulExpectedStateV1::Exact {
            generation: soul_current.generation,
            revision: soul_current.revision,
            lifecycle_state: soul_current.state,
            head_digest: soul_current.head_digest,
            manifest_digest: soul_current.manifest_digest,
        };

        let observer = Arc::new(ObservedStoreEngine::new(base_platform.storage().backend()));
        let archive_platform = observer.wrap_platform(&base_platform);
        let archive_runtime = relationship_runtime(archive_platform, owner, agent, relationship_id);
        let winner_snapshot = Arc::new(Mutex::new(None));
        let winner_snapshot_out = winner_snapshot.clone();
        let winner_platform = base_platform.clone();
        observer.before_next_commit(move || {
            let winner_runtime =
                relationship_runtime(winner_platform.clone(), owner, agent, relationship_id);
            winner_runtime
                .control_relationship_source(RelationshipSourceControlIntentV1 {
                    operation_id: "archive-race-source-v2".to_string(),
                    memory_space_id: winner_runtime.memory_space_id().to_string(),
                    relationship_id: relationship_id.to_string(),
                    mounted_subject_id: mounted,
                    counterparty_subject_ids: vec![human.clone()],
                    expected_state: RelationshipSourceExpectedStateV1::Exact {
                        revision: source_v1.current_revision,
                        state: source_v1.current_state.expect("source state"),
                        source_digest: source_v1.current_source_digest,
                        manifest_digest: source_v1.current_manifest_digest,
                    },
                    authority: RelationshipSourceControlAuthorityV1::HumanUser {
                        actor_subject_id: human,
                    },
                    action:
                        bm_core::memory::RelationshipSourceControlIntentActionV1::UpdateContribution {
                            clauses: relationship_clauses(vec![
                                "repair before escalation".to_string(),
                                "winner source must survive stale archive".to_string(),
                            ]),
                            source_asserted_at: Some(1_700_000_010),
                            evidence_digest: "b".repeat(64),
                        },
                })
                .expect("winner relationship source successor");
            *winner_snapshot_out.lock().expect("winner snapshot") = Some(
                winner_platform
                    .export_store_snapshot()
                    .expect("snapshot after winner source successor"),
            );
        });

        let error = archive_runtime
            .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
                operation_id: "archive-race-stale-archive".to_string(),
                target_subject_id: archive_runtime.scoped_runtime().mounted_subject_id.clone(),
                expected_state: archive_expected,
                authority: SubjectSoulLifecycleAuthorityV1::Maintenance {
                    system_actor_subject_id: bm_core::memory::system_governor_subject_id(owner),
                },
                action: SubjectSoulLifecycleActionV1::Archive,
            })
            .expect_err("source successor between planning and commit must reject archive");
        assert_eq!(
            error.disposition,
            SoulGovernanceSdkErrorDisposition::ExpectedStateConflict
        );
        let winner_snapshot = winner_snapshot
            .lock()
            .expect("winner snapshot")
            .clone()
            .expect("commit hook ran");
        assert_eq!(
            base_platform
                .export_store_snapshot()
                .expect("snapshot after stale archive rejection"),
            winner_snapshot,
            "stale archive must add no Soul, Source, projection, receipt, audit, or event effect"
        );
        let source_v2 = setup_runtime
            .read_relationship_source(RelationshipSourceReadRequestV1 {
                memory_space_id: setup_runtime.memory_space_id().to_string(),
                relationship_id: relationship_id.to_string(),
                mounted_subject_id: default_agent_subject_id(agent),
                selector: RelationshipSourceReadSelectorV1::Current,
            })
            .expect("winner relationship source remains current");
        assert_eq!(source_v2.current_revision, 2);
        let soul_after = setup_runtime
            .read_subject_soul(SubjectSoulReadRequestV1 {
                target_subject_id: default_agent_subject_id(agent),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            })
            .expect("Soul remains active after stale archive rejection");
        let SubjectSoulReadOutcomeV1::Verified { view: soul_after } = soul_after else {
            panic!("Soul must remain verified")
        };
        assert_eq!(soul_after.state, SubjectSoulLifecycleStateV1::Active);
    }

    #[test]
    fn historical_recall_walks_only_the_exact_scope_root_in_one_session() {
        let profile = test_host_profile();
        let platform = open_test_store_platform(
            crate::StoreBackendConfig::in_memory(profile).expect("store config"),
        )
        .expect("store");
        let seed_runtime = runtime(platform.clone());
        seed_runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![LongTermMemoryDraft {
                        kind: LongTermMemoryKind::Project,
                        topic: "historical immutable receipt".to_string(),
                        content: "Use the predecessor release receipt.".to_string(),
                        keywords: vec!["predecessor".to_string(), "receipt".to_string()],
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
                        supporting_citations: vec!["evidence:historical-predecessor".to_string()],
                        canonical_entities: Vec::new(),
                        evidence_count: Some(1),
                        observed_at: Some(1_900_000_000),
                        source_revision: Some(1),
                        governed_evidence_refs: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed predecessor");
        let predecessor = platform
            .memory_space_long_term_memory_read_store("space:owner-default")
            .expect("long-term store")
            .list(8)
            .expect("owners")
            .into_iter()
            .next()
            .expect("predecessor");
        seed_runtime
            .mutate_long_term_memory(MemoryLongTermMutationRequest {
                operation: MemoryLongTermMutation::Supersede {
                    target: crate::MemoryLongTermTarget::RecordId(predecessor.id.clone()),
                    replacement: LongTermMemoryDraft {
                        kind: predecessor.kind.clone(),
                        topic: "historical successor receipt".to_string(),
                        content: "Use the successor release receipt.".to_string(),
                        keywords: vec!["successor".to_string(), "receipt".to_string()],
                        privacy: predecessor.privacy,
                        source_chat_id: predecessor.source_chat_id.clone(),
                        source_type: Some(predecessor.source_type),
                        source_scope: Some(predecessor.source_scope),
                        subject_visibility: predecessor.subject_visibility.clone(),
                        provenance: predecessor.provenance,
                        confidence: Some(predecessor.confidence),
                        freshness: Some(predecessor.freshness),
                        stale_hint: None,
                        supporting_citations: vec!["evidence:historical-successor".to_string()],
                        canonical_entities: predecessor.canonical_entities.clone(),
                        evidence_count: Some(predecessor.evidence_count),
                        observed_at: Some(predecessor.observed_at.saturating_add(1)),
                        source_revision: Some(
                            predecessor
                                .source_revision
                                .unwrap_or_default()
                                .saturating_add(1),
                        ),
                        governed_evidence_refs: Vec::new(),
                    },
                },
                reason: "bind the historical session fixture".to_string(),
                dry_run: false,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .expect("supersede predecessor");
        let control = platform
            .read_json_namespace(LONG_TERM_CONTROL_REVISION_NAMESPACE)
            .expect("control revisions")
            .into_iter()
            .map(|(_, value)| {
                serde_json::from_value::<bm_core::memory::LongTermMemoryControlRevision>(value)
                    .expect("typed control revision")
            })
            .find(|revision| {
                revision.transition.predecessor.owner_ref.owner_id == predecessor.id
                    && revision.operation == bm_core::memory::LongTermControlOperation::Supersede
            })
            .expect("supersede control");
        let as_of_time = control
            .transition
            .terminated_at
            .checked_sub(1)
            .expect("historical interval");
        let mut historical_docs = Vec::new();
        for namespace in [
            crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
        ] {
            historical_docs.extend(
                platform
                    .read_json_namespace(namespace)
                    .expect("historical fixture namespace")
                    .into_iter()
                    .map(|(key, value)| (namespace.to_string(), key, value)),
            );
        }
        let mut expected_json_addresses = expected_historical_long_term_addresses(
            &historical_docs,
            "space:owner-default",
            "space:owner-default",
        );
        expected_json_addresses.insert(expected_authority_address(&platform));
        expected_json_addresses.extend(expected_procedural_validity_addresses(
            "space:owner-default",
            "agent:agent-main",
        ));
        expected_json_addresses.insert((
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            agent_tool_experience_scope_manifest_key(
                "space:owner-default",
                &AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: "agent:agent-main".to_string(),
                },
            )
            .expect("exact historical subject experience root"),
        ));

        let observer = Arc::new(ObservedStoreEngine::new(platform.storage().backend()));
        let observed_platform = observer.wrap_platform(&platform);
        let observed_runtime = runtime(observed_platform);
        observer.arm();

        let recall = observed_runtime
            .recall(MemoryRecallRequest {
                temporal_operation: crate::MemoryRecallTemporalOperation::HistoricalAsOf {
                    as_of_time,
                },
                query: predecessor.content.clone(),
                limit: 4,
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect("historical production recall");
        let predecessor_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, predecessor.id.clone());
        let predecessor_candidate = governed_memory_recall_candidate_id(&predecessor_ref);
        assert!(recall.store_snapshot_consistent);
        assert!(recall.source_candidate_ids.contains(&predecessor_candidate));
        assert!(recall
            .delivery_report
            .rendered_capsules
            .iter()
            .any(|capsule| capsule.owner_ref == predecessor_ref));

        let observation = observer.observation();
        assert!(observation.open_count >= 1);
        assert!(observation.blob_reads.is_empty());
        let actual_json_addresses = observation
            .json_reads
            .iter()
            .map(|read| (read.namespace.clone(), read.key.clone()))
            .collect::<BTreeSet<_>>();
        assert_eq!(actual_json_addresses, expected_json_addresses);

        observer.arm();
        let error = observed_runtime
            .recall(MemoryRecallRequest {
                temporal_operation: crate::MemoryRecallTemporalOperation::HistoricalAsOf {
                    as_of_time: u64::MAX,
                },
                query: predecessor.content,
                limit: 4,
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect_err("future as-of must fail without a success receipt");
        assert_eq!(error.stage(), "governed_historical_recall");
        let failed = observer.observation();
        assert!(failed.open_count >= 1);
    }
}
