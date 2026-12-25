#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
pub(super) mod recall_immutable_session_observer_tests {
    use super::super::*;
    use crate::store_internal::StoreScopedVisualMediaProjection;
    use crate::store_internal::{
        StoreAdmissionAuthority, StoreBoundedKnownBlobRead, StoreBoundedKnownJsonRead,
        StoreBoundedKnownKeyReadResult, StoreImmutableReadSession, StoreReadSessionState,
        StoreScopedProjection, StoreScopedProjectionReplaceReport,
        StoreScopedProjectionReplaceRequest, StoreScopedProjectionRequest,
    };
    use crate::{
        MemoryStoreEvent, StoreCapacityBudget, StoreConsistentReadRequest,
        StoreConsistentReadResult, StoreEngine, StoreEventLog, StoreSnapshotBlob,
        StoreSnapshotJsonDoc, StoreSnapshotReplaceReport, StoreTransactionAdmission,
        StoreTransactionReport, StoreTransactionRequest,
    };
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

    #[derive(Clone, Default)]
    struct RecallReadObservation {
        open_count: usize,
        receipt_count: usize,
        direct_read_count: usize,
        direct_read_operations: Vec<String>,
        requested_json_keys: BTreeSet<(String, String)>,
        json_reads: Vec<StoreBoundedKnownJsonRead>,
        blob_reads: Vec<StoreBoundedKnownBlobRead>,
        inner_receipt: Option<crate::StoreReadReceipt>,
        shadow_receipt: Option<crate::StoreReadReceipt>,
    }

    #[derive(Default)]
    struct RecallReadObserverState {
        armed: bool,
        reject_direct_reads: bool,
        observation: RecallReadObservation,
    }

    pub(in crate::runtime) struct ObservedStoreEngine {
        inner: Arc<dyn StoreEngine>,
        state: Arc<Mutex<RecallReadObserverState>>,
        before_next_commit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl ObservedStoreEngine {
        pub(in crate::runtime) fn new(inner: Arc<dyn StoreEngine>) -> Self {
            Self {
                inner,
                state: Arc::new(Mutex::new(RecallReadObserverState::default())),
                before_next_commit: Mutex::new(None),
            }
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
            state.reject_direct_reads = true;
            state.observation = RecallReadObservation::default();
        }

        fn arm_counting(&self) {
            let mut state = self.state.lock().expect("observer state");
            state.armed = true;
            state.reject_direct_reads = false;
            state.observation = RecallReadObservation::default();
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
            *self.state.lock().expect("observer state") = RecallReadObserverState::default();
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

        fn reject_direct_read_if_armed(&self, operation: &str) -> Result<()> {
            let mut state = self.state.lock().expect("observer state");
            if !state.armed {
                return Ok(());
            }
            state.observation.direct_read_count =
                state.observation.direct_read_count.saturating_add(1);
            state
                .observation
                .direct_read_operations
                .push(operation.to_string());
            if state.reject_direct_reads {
                Err(Error::config(
                    "recall_observer_direct_read",
                    format!("production recall used forbidden direct read path: {operation}"),
                ))
            } else {
                Ok(())
            }
        }
    }

    struct ObservedImmutableReadSession<'a> {
        inner: Box<dyn StoreImmutableReadSession + 'a>,
        state: Arc<Mutex<RecallReadObserverState>>,
        shadow: StoreReadSessionState,
    }

    impl StoreImmutableReadSession for ObservedImmutableReadSession<'_> {
        fn json_keys_with_prefix(
            &mut self,
            namespace: &str,
            prefix: &str,
            after: &str,
            limit: usize,
        ) -> Result<Vec<String>> {
            self.inner
                .json_keys_with_prefix(namespace, prefix, after, limit)
        }

        fn recent_catalog_heads(
            &mut self,
            space: &str,
            subject: &str,
            channel: &str,
            limit: usize,
        ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
            self.inner
                .recent_catalog_heads(space, subject, channel, limit)
        }
        fn read_json_known_keys(
            &mut self,
            addresses: &[(String, String)],
        ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
            let reads = self.inner.read_json_known_keys(addresses)?;
            for read in &reads {
                self.shadow
                    .record_json(&read.namespace, &read.key, read.value.clone())?;
            }
            self.state
                .lock()
                .expect("observer state")
                .observation
                .json_reads
                .extend(reads.iter().cloned());
            Ok(reads)
        }

        fn read_blob_known_keys(
            &mut self,
            addresses: &[(String, String)],
        ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
            let reads = self.inner.read_blob_known_keys(addresses)?;
            for read in &reads {
                self.shadow
                    .record_blob(&read.namespace, &read.key, read.value.clone())?;
            }
            self.state
                .lock()
                .expect("observer state")
                .observation
                .blob_reads
                .extend(reads.iter().cloned());
            Ok(reads)
        }

        fn receipt(&self) -> Result<crate::StoreReadReceipt> {
            let inner = self.inner.receipt()?;
            let shadow = self.shadow.receipt()?;
            if inner != shadow {
                return Err(Error::config(
                    "recall_observer_receipt",
                    "backend receipt differs from the actual known-key read transcript",
                ));
            }
            let mut state = self.state.lock().expect("observer state");
            state.observation.receipt_count = state.observation.receipt_count.saturating_add(1);
            state.observation.inner_receipt = Some(inner.clone());
            state.observation.shadow_receipt = Some(shadow);
            Ok(inner)
        }
    }

    impl StoreEventLog for ObservedStoreEngine {
        fn append_event(&self, event: MemoryStoreEvent) -> Result<()> {
            self.inner.append_event(event)
        }

        fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
            self.reject_direct_read_if_armed("read_events")?;
            self.inner.read_events()
        }
    }

    impl StoreEngine for ObservedStoreEngine {
        fn admission_authority(&self) -> &StoreAdmissionAuthority {
            self.inner.admission_authority()
        }

        fn read_metric_events(
            &self,
            capacity: StoreCapacityBudget,
        ) -> Result<crate::store_internal::StoreMetricEventSourceRead> {
            self.reject_direct_read_if_armed("read_metric_events")?;
            self.inner.read_metric_events(capacity)
        }

        fn store_capacity(&self) -> StoreCapacityBudget {
            self.inner.store_capacity()
        }

        fn commit_transaction_admitted(
            &self,
            request: &StoreTransactionRequest,
            admission: &StoreTransactionAdmission,
        ) -> Result<StoreTransactionReport> {
            if let Some(hook) = self.before_next_commit.lock().expect("commit hook").take() {
                hook();
            }
            self.inner.commit_transaction_admitted(request, admission)
        }

        fn read_consistent(
            &self,
            request: &StoreConsistentReadRequest,
        ) -> Result<StoreConsistentReadResult> {
            self.reject_direct_read_if_armed("read_consistent")?;
            self.inner.read_consistent(request)
        }

        fn read_consistent_known_keys(
            &self,
            json_keys: &[(String, String)],
            blob_keys: &[(String, String)],
            include_events: bool,
            capacity: StoreCapacityBudget,
        ) -> Result<StoreBoundedKnownKeyReadResult> {
            self.state
                .lock()
                .expect("observer state")
                .observation
                .requested_json_keys
                .extend(json_keys.iter().cloned());
            self.reject_direct_read_if_armed("read_consistent_known_keys")?;
            self.inner
                .read_consistent_known_keys(json_keys, blob_keys, include_events, capacity)
        }

        fn open_immutable_read_session<'a>(
            &'a self,
            capacity: StoreCapacityBudget,
        ) -> Result<Box<dyn StoreImmutableReadSession + 'a>> {
            {
                let mut state = self.state.lock().expect("observer state");
                if state.armed {
                    state.observation.open_count = state.observation.open_count.saturating_add(1);
                    if state.observation.open_count != 1 {
                        return Err(Error::config(
                            "recall_observer_second_session",
                            "production recall opened more than one immutable read session",
                        ));
                    }
                }
            }
            let inner = self.inner.open_immutable_read_session(capacity)?;
            Ok(Box::new(ObservedImmutableReadSession {
                inner,
                state: self.state.clone(),
                shadow: StoreReadSessionState::new(capacity),
            }))
        }

        fn read_scoped_projection(
            &self,
            request: &StoreScopedProjectionRequest,
            capacity: StoreCapacityBudget,
        ) -> Result<StoreScopedProjection> {
            self.reject_direct_read_if_armed("read_scoped_projection")?;
            self.inner.read_scoped_projection(request, capacity)
        }

        fn read_scoped_projection_with_visual_media(
            &self,
            request: &StoreScopedProjectionRequest,
            capacity: StoreCapacityBudget,
        ) -> Result<StoreScopedVisualMediaProjection> {
            self.reject_direct_read_if_armed("read_scoped_projection_with_visual_media")?;
            self.inner
                .read_scoped_projection_with_visual_media(request, capacity)
        }

        fn read_scoped_projection_with_transcript_blobs(
            &self,
            request: &StoreScopedProjectionRequest,
            capacity: StoreCapacityBudget,
            include_visual_media: bool,
        ) -> Result<StoreScopedVisualMediaProjection> {
            self.reject_direct_read_if_armed("read_scoped_projection_with_transcript_blobs")?;
            self.inner.read_scoped_projection_with_transcript_blobs(
                request,
                capacity,
                include_visual_media,
            )
        }

        fn replace_scoped_projection(
            &self,
            request: &StoreScopedProjectionReplaceRequest,
            admission: &StoreTransactionAdmission,
        ) -> Result<StoreScopedProjectionReplaceReport> {
            self.inner.replace_scoped_projection(request, admission)
        }

        fn replace_scoped_projection_with_visual_media(
            &self,
            request: &StoreScopedProjectionReplaceRequest,
            media_blobs: &[StoreSnapshotBlob],
            admission: &StoreTransactionAdmission,
        ) -> Result<StoreScopedProjectionReplaceReport> {
            self.inner
                .replace_scoped_projection_with_visual_media(request, media_blobs, admission)
        }

        fn get_json_value(&self, namespace: &str, key: &str) -> Result<Option<serde_json::Value>> {
            self.state
                .lock()
                .expect("observer state")
                .observation
                .requested_json_keys
                .insert((namespace.into(), key.into()));
            self.reject_direct_read_if_armed(&format!("get_json_value:{namespace}"))?;
            self.inner.get_json_value(namespace, key)
        }

        fn put_json_value(
            &self,
            namespace: &str,
            key: &str,
            value: serde_json::Value,
        ) -> Result<()> {
            self.inner.put_json_value(namespace, key, value)
        }

        fn delete_json_value(&self, namespace: &str, key: &str) -> Result<bool> {
            self.inner.delete_json_value(namespace, key)
        }

        fn list_json_keys(&self, namespace: &str) -> Result<Vec<String>> {
            self.reject_direct_read_if_armed(&format!("list_json_keys:{namespace}"))?;
            self.inner.list_json_keys(namespace)
        }

        fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
            self.reject_direct_read_if_armed(&format!("get_blob:{namespace}"))?;
            self.inner.get_blob(namespace, key)
        }

        fn put_blob(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()> {
            self.inner.put_blob(namespace, key, value)
        }

        fn delete_blob(&self, namespace: &str, key: &str) -> Result<bool> {
            self.inner.delete_blob(namespace, key)
        }

        fn list_blob_keys(&self, namespace: &str) -> Result<Vec<String>> {
            self.reject_direct_read_if_armed(&format!("list_blob_keys:{namespace}"))?;
            self.inner.list_blob_keys(namespace)
        }

        fn replace_snapshot(
            &self,
            json_namespaces: &[&str],
            blob_namespaces: &[&str],
            json_docs: &[StoreSnapshotJsonDoc],
            blobs: &[StoreSnapshotBlob],
            events: &[MemoryStoreEvent],
        ) -> Result<StoreSnapshotReplaceReport> {
            self.inner
                .replace_snapshot(json_namespaces, blob_namespaces, json_docs, blobs, events)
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
            .read_subject_authority("space:owner-default")
            .unwrap()
            .unwrap();
        let crate::store_internal::StoreJsonPrecondition::Exact { namespace, key, .. } =
            StorePlatform::subject_authority_precondition(&root).unwrap()
        else {
            panic!("a mounted registry requires an exact authority key")
        };
        (namespace, key)
    }

    fn runtime(platform: StorePlatform) -> MemoryRuntime {
        runtime_for_owner(platform, "owner-default")
    }

    #[test]
    fn long_term_render_closure_rejects_duplicate_missing_extra_and_drift() {
        let profile = test_host_profile();
        let platform = open_test_store_platform(
            crate::store_internal::StoreBackendConfig::in_memory(profile).expect("store config"),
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
        let index = crate::store_internal::recall_index::decode_typed_recall_index::<T>(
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

    struct FixtureRecallScope<'a> {
        memory_space_id: &'a str,
        mounted_subject_id: &'a str,
        channel_id: &'a str,
        chat_id: &'a str,
        conversation_id: &'a str,
        query_facets: &'a [QueryFacet],
        max_facet_owner_docs: usize,
    }

    struct FixtureRecallAddresses {
        json: BTreeSet<(String, String)>,
        blobs: BTreeSet<(String, String)>,
    }

    fn expected_fixture_recall_addresses(
        json_docs: &[StoreSnapshotJsonDoc],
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
        let docs = json_docs
            .iter()
            .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut json_addresses = BTreeSet::new();
        let mut blob_addresses = BTreeSet::new();

        use crate::store_internal::recall_index::RecallIndexAddressKind::Blob;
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
        use crate::store_internal::{
            catalog_head_key, catalog_state_key, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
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
            crate::store_internal::compaction::CHECKPOINT.into(),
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
                crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
                long_term_scope_key.clone(),
            ));
            let root = fixture_json::<LongTermMemoryVersionScopeManifest>(
                &docs,
                crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                &long_term_scope_key,
            );
            let head_binding = root
                .head_bindings
                .iter()
                .find(|binding| binding.owner_ref == owner_ref)
                .expect("fixture head binding");
            json_addresses.insert((
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                head_binding.head_physical_key.clone(),
            ));
            let head = fixture_json::<LongTermMemoryHeadManifest>(
                &docs,
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &head_binding.head_physical_key,
            );
            for retained in &head.retained_revision_digests {
                json_addresses.insert((
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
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
        json_docs: &[StoreSnapshotJsonDoc],
        memory_space_id: &str,
        long_term_owner_id: &str,
    ) -> BTreeSet<(String, String)> {
        let docs = json_docs
            .iter()
            .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
            .collect::<BTreeMap<_, _>>();
        let root_key = long_term_version_scope_manifest_key(memory_space_id, long_term_owner_id)
            .expect("historical long-term root key");
        let root_address = (
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            root_key.clone(),
        );
        let mut addresses = BTreeSet::from([root_address]);
        let root = fixture_json::<LongTermMemoryVersionScopeManifest>(
            &docs,
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &root_key,
        );
        for binding in &root.head_bindings {
            addresses.insert((
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                binding.head_physical_key.clone(),
            ));
            let head = fixture_json::<LongTermMemoryHeadManifest>(
                &docs,
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &binding.head_physical_key,
            );
            for retained in &head.retained_revision_digests {
                addresses.insert((
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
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
                crate::store_internal::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                scope.root_key().unwrap(),
            ),
            (
                crate::store_internal::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE.into(),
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
        StorePlatform::open_with_nonproduction_probe(
            crate::store_internal::StoreBackendConfig::in_memory(profile).expect("store config"),
            Arc::new(FirmwareHeap),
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
            crate::store_internal::StoreBackendConfig::sqlite(
                root.0.join("memory.sqlite3"),
                test_host_profile(),
            )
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
            &fixture_snapshot.json_docs,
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
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            ));
            expected_runtime_skill_addresses.insert((
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            ));
            if let Some(manifest_doc) = fixture_snapshot.json_docs.iter().find(|doc| {
                doc.namespace == crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
                    && doc.key == manifest_key
            }) {
                let manifest =
                    serde_json::from_value::<RuntimeSkillScopeManifest>(manifest_doc.value.clone())
                        .expect("runtime skill scope manifest fixture");
                for binding in manifest.owner_bindings {
                    let address = (
                        crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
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
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            ));
            let manifest_doc = fixture_snapshot.json_docs.iter().find(|doc| {
                doc.namespace == crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
                    && doc.key == manifest_key
            });
            if manifest_required {
                assert!(
                    manifest_doc.is_some(),
                    "cross-space Subject manifest must exist after the accepted write"
                );
            }
            if let Some(manifest_doc) = manifest_doc {
                let manifest =
                    serde_json::from_value::<RuntimeSkillScopeManifest>(manifest_doc.value.clone())
                        .expect("cross-space RuntimeSkill scope manifest fixture");
                if manifest_required {
                    assert_eq!(manifest.owner_count, 1);
                    assert_eq!(manifest.owner_bindings.len(), 1);
                }
                for binding in manifest.owner_bindings {
                    let owner_doc = fixture_snapshot
                        .json_docs
                        .iter()
                        .find(|doc| {
                            doc.namespace == crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE
                                && doc.key == binding.owner_physical_key
                        })
                        .expect("cross-space RuntimeSkill owner fixture");
                    let owner =
                        serde_json::from_value::<RuntimeSkillOwnerRecord>(owner_doc.value.clone())
                            .expect("cross-space typed RuntimeSkill owner");
                    assert_eq!(owner.memory_space_id, "space:other-owner");
                    assert_eq!(owner.owning_scope, owning_scope);
                    assert_eq!(owner.procedural_content.topic, "cross space only sentinel");
                    forbidden_cross_space_runtime_skill_addresses.insert((
                        crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                        binding.owner_physical_key,
                    ));
                }
            }
        }
        assert!(
            expected_addresses.blobs.is_empty(),
            "this fixture must remain JSON-only"
        );

        let observer = Arc::new(ObservedStoreEngine::new(platform.engine_for_test()));
        let observed_platform = platform.with_engine_for_test(observer.clone());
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
        assert_eq!(observation.open_count, 1);
        assert_eq!(observation.receipt_count, 1);
        assert_eq!(observation.direct_read_count, 0);
        assert_eq!(observation.inner_receipt, observation.shadow_receipt);
        let receipt = observation.inner_receipt.expect("private receipt");
        assert!(!receipt.state_digest.is_empty());
        assert_eq!(
            receipt.entry_count,
            observation
                .json_reads
                .len()
                .saturating_add(observation.blob_reads.len())
        );
        assert_eq!(
            receipt.json_doc_count,
            observation
                .json_reads
                .iter()
                .filter(|read| read.value.is_some())
                .count()
        );
        assert_eq!(
            receipt.blob_count,
            observation
                .blob_reads
                .iter()
                .filter(|read| read.value.is_some())
                .count()
        );
        assert_eq!(
            receipt.json_bytes,
            observation
                .json_reads
                .iter()
                .filter_map(|read| read.value.as_ref())
                .map(|value| serde_json::to_vec(value).expect("canonical JSON").len())
                .sum::<usize>()
        );
        assert_eq!(
            receipt.blob_bytes,
            observation
                .blob_reads
                .iter()
                .filter_map(|read| read.value.as_ref())
                .map(Vec::len)
                .sum::<usize>()
        );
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
        assert_eq!(
            actual_json_addresses.len(),
            observation.json_reads.len(),
            "the immutable session must never reread a JSON address"
        );
        assert_eq!(
            actual_blob_addresses.len(),
            observation.blob_reads.len(),
            "the immutable session must never reread a blob address"
        );
        assert_eq!(actual_json_addresses, expected_addresses.json);
        assert_eq!(actual_blob_addresses, expected_addresses.blobs);
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner.id.clone());
        for required in [
            (
                crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
                long_term_version_scope_manifest_key("space:owner-default", "space:owner-default")
                    .expect("scope manifest key"),
            ),
            (
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                long_term_version_head_key(
                    "space:owner-default",
                    "space:owner-default",
                    &owner_ref,
                )
                .expect("head key"),
            ),
            (
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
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
        assert_eq!(
            projected.direct_read_operations,
            [
                "list_json_keys:conversation_meta",
                "get_json_value:conversation_recall_manifests",
                "get_json_value:conversation_catalog_heads",
                "get_json_value:active_task_run_by_chat_indexes",
                "get_json_value:active_task_run_by_chat_indexes",
                "get_json_value:conversation_meta",
                "list_json_keys:conversation_meta",
                "list_json_keys:remind_at",
                "get_json_value:world_sense",
                "get_json_value:subject_authority_root"
            ]
        );
        assert_eq!(projected.open_count, 1);
        assert_eq!(projected.receipt_count, 1);
        assert_eq!(projected.inner_receipt, projected.shadow_receipt);
        for governed_namespace in [
            crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE,
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            MEMORY_FACET_INDEX_NAMESPACE,
            MEMORY_FACET_POSTING_NAMESPACE,
        ] {
            assert!(
                projected
                    .direct_read_operations
                    .iter()
                    .all(|operation| !operation.ends_with(governed_namespace)),
                "projection reread a governed owner namespace outside the immutable session: {:?}",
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
        assert_eq!(excluded.open_count, 1);
        assert_eq!(excluded.receipt_count, 1);
        assert_eq!(excluded.direct_read_count, 0);
        assert_eq!(excluded.inner_receipt, excluded.shadow_receipt);
        let excluded_json_addresses = excluded
            .json_reads
            .iter()
            .map(|read| (read.namespace.clone(), read.key.clone()))
            .collect::<BTreeSet<_>>();
        assert_eq!(
            excluded_json_addresses.len(),
            excluded.json_reads.len(),
            "cross-space exclusion must not reread a JSON address"
        );
        let excluded_runtime_skill_addresses = excluded_json_addresses
            .iter()
            .filter(|(namespace, _)| {
                namespace == crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
                    || namespace == crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE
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
            .engine_for_test()
            .get_json_value(
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                &subject_manifest_key,
            )
            .expect("read subject RuntimeSkill manifest")
            .expect("subject RuntimeSkill manifest exists");
        malformed_manifest["owner_count"] = serde_json::json!(2);
        platform
            .engine_for_test()
            .put_json_value(
                crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                &subject_manifest_key,
                malformed_manifest,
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
        assert_eq!(malformed.open_count, 1);
        assert_eq!(malformed.receipt_count, 0);
        assert_eq!(malformed.direct_read_count, 0);

        assert_eq!(
            observer
                .get_json_value("forbidden-live", "sentinel")
                .expect_err("observer direct-read sentinel")
                .stage(),
            "recall_observer_direct_read"
        );
        let second_session_error = match observer.open_immutable_read_session(platform.capacity()) {
            Ok(_) => panic!("observer second-session sentinel"),
            Err(error) => error,
        };
        assert_eq!(
            second_session_error.stage(),
            "recall_observer_second_session"
        );
    }

    #[test]
    fn procedural_projection_adds_zero_soul_owner_reads() {
        let platform = observed_esp_test_store();
        let observer = Arc::new(ObservedStoreEngine::new(platform.engine_for_test()));
        let observed_platform = platform.with_engine_for_test(observer.clone());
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
            crate::store_internal::StoreBackendConfig::in_memory(profile).expect("store config"),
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

        let observer = Arc::new(ObservedStoreEngine::new(base_platform.engine_for_test()));
        let archive_platform = base_platform.with_engine_for_test(observer.clone());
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
            crate::store_internal::StoreBackendConfig::in_memory(profile).expect("store config"),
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
            .map(|doc| {
                serde_json::from_value::<bm_core::memory::LongTermMemoryControlRevision>(doc.value)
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
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
        ] {
            historical_docs.extend(
                platform
                    .read_json_namespace(namespace)
                    .expect("historical fixture namespace"),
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

        let observer = Arc::new(ObservedStoreEngine::new(platform.engine_for_test()));
        let observed_platform = platform.with_engine_for_test(observer.clone());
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
        assert_eq!(observation.open_count, 1);
        assert_eq!(observation.receipt_count, 1);
        assert_eq!(observation.direct_read_count, 0);
        assert_eq!(observation.inner_receipt, observation.shadow_receipt);
        assert!(observation.blob_reads.is_empty());
        let actual_json_addresses = observation
            .json_reads
            .iter()
            .map(|read| (read.namespace.clone(), read.key.clone()))
            .collect::<BTreeSet<_>>();
        assert_eq!(actual_json_addresses.len(), observation.json_reads.len());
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
        assert_eq!(failed.open_count, 1);
        assert_eq!(failed.receipt_count, 0);
        assert_eq!(failed.direct_read_count, 0);
    }
}
