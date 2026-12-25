use super::*;

use bm_core::memory::RelationshipScope;

use crate::store_internal::post_turn_governance::{
    release_claimed_governance_job_for_shutdown as store_release_claimed_job_for_shutdown,
    yield_claimed_governance_job as store_yield_claimed_job,
};
use crate::{MemoryGovernanceClaimedJobYieldReport, MemoryGovernanceClaimedJobYieldRequest};

impl MemoryRuntime {
    pub(crate) fn governance_job_status_boxed(
        &self,
        job_id: &str,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(
            self.governance_job_status(crate::MemoryGovernanceJobStatusRequest {
                job_id: job_id.to_owned(),
            })?
            .job,
        ))
    }

    pub(crate) fn prepare_governance_attempt_authority_boxed(
        &self,
        request: crate::MemoryGovernanceAttemptAuthorityRequest,
    ) -> Result<Box<bm_core::memory::PostTurnGovernanceAttemptAuthorityV3>> {
        Ok(Box::new(
            self.prepare_governance_attempt_authority(request)?
                .authority,
        ))
    }

    pub(crate) fn claim_governance_job_boxed(
        &self,
        request: Box<crate::MemoryGovernanceJobClaimRequest>,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.claim_governance_job(*request)?.job))
    }

    pub(crate) fn fail_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceJobFailRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.fail_governance_job(request)?.job))
    }

    pub(crate) fn block_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.block_governance_job(request)?.job))
    }

    pub(crate) fn block_claimed_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceClaimedJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.block_claimed_governance_job(request)?.job))
    }

    pub fn yield_claimed_governance_job(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<MemoryGovernanceClaimedJobYieldReport> {
        let job = *self.yield_claimed_governance_job_boxed(request)?;
        self.notify_learning_wake_sinks();
        Ok(MemoryGovernanceClaimedJobYieldReport { job })
    }

    pub(crate) fn yield_claimed_governance_job_boxed(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_yield",
                "claimed governance yield requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_yield", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let job = store_yield_claimed_job(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            &request.lease_owner,
            request.lease_epoch,
            request.retry_after_secs,
            self.config.clock.now_secs(),
        )?;
        Ok(Box::new(job))
    }

    pub(crate) fn release_claimed_governance_job_for_shutdown(
        &self,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
    ) -> Result<bool> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let Some(store_platform) = self.config.store_platform.as_ref() else {
            return Ok(false);
        };
        let Some(before) = read_governance_job(store_platform, job_id.trim())? else {
            return Ok(false);
        };
        self.validate_governance_job_runtime_scope(&before)?;
        let now_secs = self.governance_now_secs().max(1);
        let released = store_release_claimed_job_for_shutdown(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            lease_owner,
            lease_epoch,
            now_secs,
        )?;
        if released {
            self.notify_learning_wake_sinks();
        }
        Ok(released)
    }

    pub(crate) fn discover_semantic_governance_job(
        &self,
        now_secs: u64,
        execution_available: bool,
    ) -> Result<crate::learning::SemanticLearningDiscovery> {
        let store = self.governance_discovery_store()?;
        let identity = PostTurnGovernanceIdentityV2::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            "runtime-scope-job-query",
            "runtime-scope-job-query",
        )?;
        let mut schedule = crate::semantic_discovery::SemanticJobSchedule::default();
        self.observe_governance_scope(
            store,
            &identity.scope_id(),
            &mut schedule,
            now_secs,
            execution_available,
        )?;
        schedule.resolve(|id| read_scheduling_job(store, id))
    }

    pub(crate) fn discover_subject_learning_lanes(
        &self,
        state: &crate::semantic_discovery::SubjectGovernanceScanState,
        now_secs: u64,
        execution_available: bool,
    ) -> Result<(
        crate::learning::SemanticLearningDiscovery,
        crate::learning::LearningQueueDiscovery<Box<bm_core::memory::ProceduralFeedbackJobV2>>,
    )> {
        use crate::semantic_discovery::SubjectGovernanceScan;

        const SCOPES_PER_CYCLE: usize = 8;
        let store = self.governance_discovery_store()?;
        let mut continuation = state
            .continuation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut scan = continuation
            .take()
            .filter(|scan| scan.execution_available == execution_available)
            .unwrap_or_else(|| SubjectGovernanceScan {
                after: String::new(),
                semantic_done: false,
                procedural_after: String::new(),
                started_at: now_secs,
                execution_available,
                wake_generation: state.generation(),
                schedule: Default::default(),
                procedural: Default::default(),
            });
        let mut budget = SCOPES_PER_CYCLE;
        if !scan.semantic_done {
            let mut keys = store.governance_scope_keys_page(
                &self.config.memory_space_id,
                &self.config.subject_id,
                &scan.after,
                budget + 1,
            )?;
            let has_next_page = keys.len() > budget;
            keys.truncate(budget);
            for key in &keys {
                self.observe_governance_scope(
                    store,
                    key,
                    &mut scan.schedule,
                    scan.started_at,
                    execution_available,
                )?;
            }
            budget = budget.saturating_sub(keys.len());
            if has_next_page {
                scan.after = keys.pop().ok_or_else(|| {
                    Error::config("post_turn_governance_job_discovery", "missing scope cursor")
                })?;
                scan.schedule.release_cached_jobs();
                *continuation = Some(scan);
                return Ok((
                    crate::learning::SemanticLearningDiscovery {
                        scan_pending: true,
                        ..Default::default()
                    },
                    Default::default(),
                ));
            }
            scan.semantic_done = true;
            scan.schedule.release_cached_jobs();
        }
        if self.discover_subject_procedural_feedback_step(
            &mut scan.procedural_after,
            budget,
            scan.started_at,
            &mut scan.procedural,
        )? {
            *continuation = Some(scan);
            return Ok((
                crate::learning::SemanticLearningDiscovery {
                    scan_pending: true,
                    ..Default::default()
                },
                Default::default(),
            ));
        }

        // A notification during the sweep can refer to an already visited scope.
        // Finish the current arbitration and immediately run a fresh sweep.
        let resolved = scan.schedule.resolve(|id| read_scheduling_job(store, id));
        let changed = state.generation() != scan.wake_generation;
        let mut discovery = match resolved {
            Ok(discovery) => discovery,
            Err(Error::Conflict { .. }) => {
                return Ok((
                    crate::learning::SemanticLearningDiscovery {
                        scan_pending: true,
                        ..Default::default()
                    },
                    Default::default(),
                ));
            }
            Err(error) => return Err(error),
        };
        discovery.scan_pending = changed;
        Ok((discovery, scan.procedural))
    }

    fn governance_discovery_store(&self) -> Result<&crate::store_internal::StorePlatform> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_job_discovery",
                "governance discovery requires StorePlatform",
            )
        })
    }

    fn observe_governance_scope(
        &self,
        store: &crate::store_internal::StorePlatform,
        key: &str,
        schedule: &mut crate::semantic_discovery::SemanticJobSchedule,
        now_secs: u64,
        execution_available: bool,
    ) -> Result<()> {
        use crate::semantic_discovery::{configuration_block, ConfigurationProbe};

        let Some(mut index) = read_governance_scope_index(store, key)? else {
            return Ok(());
        };
        if index.memory_space_id != self.config.memory_space_id
            || index.mounted_subject_id != self.config.subject_id
        {
            return Err(Error::config(
                "post_turn_governance_job_discovery",
                "scope index differs from the mounted subject",
            ));
        }
        // Inspect readily schedulable refs before any job whose external
        // configuration must be resolved from the authoritative document.
        index.active_jobs.sort_unstable_by_key(|reference| {
            reference.status == PostTurnGovernanceJobStatusV2::BlockedConfiguration
        });
        for reference in index.active_jobs {
            schedule.observe(
                &index.scope_index_key,
                reference,
                now_secs,
                execution_available,
                |reference| {
                    let job = read_scheduling_job(store, &reference.job_id)?;
                    let reason = configuration_block(
                        job.execution_block_authority
                            .as_ref()
                            .map(|authority| authority.typed_block_reason),
                        || Ok(self.find_governance_binding_snapshot(&job)?.is_some()),
                    )?;
                    Ok(ConfigurationProbe {
                        reason,
                        loaded: Some(job),
                    })
                },
            )?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn runtime_for_subject_governance_job(
        self: &Arc<Self>,
        job: &PostTurnGovernanceJob,
    ) -> Result<Arc<Self>> {
        let identity = &job.identity;
        self.require_subject_learning_scope(
            &identity.memory_space_id,
            &identity.mounted_subject_id,
        )?;
        let source = self.load_governance_transcript(job)?;
        Self::verify_governance_transcript_commitment(job, &source)?;
        self.rebind_governance_source(job, Some(&source))
    }

    pub(crate) fn runtime_for_subject_governance_job_or_unverified_scope(
        self: &Arc<Self>,
        job: &PostTurnGovernanceJob,
    ) -> Result<Arc<Self>> {
        let identity = &job.identity;
        self.require_subject_learning_scope(
            &identity.memory_space_id,
            &identity.mounted_subject_id,
        )?;
        // Missing or withdrawn records still need the scheduler's existing
        // cancellation path. Never rebind a trusted scope from unverified data.
        let verified = self
            .load_governance_transcript(job)
            .ok()
            .filter(|record| Self::verify_governance_transcript_commitment(job, record).is_ok());
        self.rebind_governance_source(job, verified.as_ref())
    }

    fn rebind_governance_source(
        self: &Arc<Self>,
        job: &PostTurnGovernanceJob,
        source: Option<&TranscriptTurnRecord>,
    ) -> Result<Arc<Self>> {
        let identity = &job.identity;
        let relationship = if let Some(source) = source {
            let scope = source.require_source_scope()?;
            scope.authorize_learning_worker(
                &self.config.subject_registry,
                &self.config.scoped_runtime,
            )?;
            scope.relationship().cloned()
        } else {
            None
        };
        self.rebind_subject_learning_scope(
            &identity.channel_id,
            &identity.chat_id,
            &identity.conversation_id,
            relationship,
        )
    }

    pub(crate) fn runtime_for_subject_learning_scope(
        self: &Arc<Self>,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: &str,
        chat_id: &str,
        conversation_id: &str,
        mounted_relationship_id: Option<&str>,
    ) -> Result<Arc<Self>> {
        self.require_subject_learning_scope(memory_space_id, mounted_subject_id)?;
        self.rebind_subject_learning_scope(
            channel_id,
            chat_id,
            conversation_id,
            mounted_relationship_id.map(|relationship_id| RelationshipScope {
                relationship_id: relationship_id.to_owned(),
                channel: channel_id.to_owned(),
                conversation_id: Some(conversation_id.to_owned()),
            }),
        )
    }

    fn require_subject_learning_scope(
        &self,
        memory_space_id: &str,
        subject_id: &str,
    ) -> Result<()> {
        if memory_space_id != self.config.memory_space_id || subject_id != self.config.subject_id {
            return Err(Error::config(
                "post_turn_governance_scope",
                "governance job subject differs from mounted runtime",
            ));
        }
        Ok(())
    }

    fn rebind_subject_learning_scope(
        self: &Arc<Self>,
        channel_id: &str,
        chat_id: &str,
        conversation_id: &str,
        relationship: Option<RelationshipScope>,
    ) -> Result<Arc<Self>> {
        let current = &self.config.scope;
        if channel_id == current.channel
            && chat_id == current.chat_id
            && conversation_id == current.conversation_id_or_chat_id()
            && relationship == self.config.scoped_runtime.relationship_scope
        {
            return Ok(Arc::clone(self));
        }
        let next_scope = MemoryScope {
            channel: channel_id.to_owned(),
            chat_id: chat_id.to_owned(),
            conversation_id: Some(conversation_id.to_owned()),
        };
        // The source relationship belongs to the verified turn. Its speaker
        // attribution is evidence and does not confer the worker's privileges.
        let mut next_scoped_rt = self.config.scoped_runtime.clone();
        next_scoped_rt.relationship_scope = relationship;
        self.learning_runtime_with_scope(next_scope, next_scoped_rt)
    }

    /// Only the factual planner uses the originating actor's private partition.
    /// Lease, disclosure, Soul and completion remain on the worker runtime.
    pub(super) fn factual_learning_runtime(
        &self,
        source: &TranscriptTurnRecord,
    ) -> Result<Option<Arc<Self>>> {
        let scope = source.require_source_scope()?;
        if scope
            == &bm_core::memory::PrivateFactScope::resolve(
                &self.config.subject_registry,
                &self.config.scoped_runtime,
            )?
        {
            return Ok(None);
        }
        let mut scoped = self.config.scoped_runtime.clone();
        scoped
            .actor_subject_id
            .clone_from(&scope.actor().subject_id);
        scoped.relationship_scope = scope.relationship().cloned();
        let mut next = self.config.scope.clone();
        next.conversation_id = Some(source.key.conversation_id.clone());
        self.learning_runtime_with_scope(next, scoped).map(Some)
    }

    fn learning_runtime_with_scope(
        &self,
        next_scope: MemoryScope,
        next_scoped_rt: SubjectScopedRuntime,
    ) -> Result<Arc<Self>> {
        let conversation_id = next_scope.conversation_id_or_chat_id().to_owned();
        let mut event_scope = self.memory_write_transaction_scope();
        event_scope.channel.clone_from(&next_scope.channel);
        event_scope.chat_id.clone_from(&next_scope.chat_id);
        event_scope
            .conversation_id
            .clone_from(&next_scope.conversation_id);
        let store = self
            .config
            .store_platform
            .clone()
            .ok_or_else(|| {
                Error::config("post_turn_governance_scope", "StorePlatform is unavailable")
            })?
            .with_runtime_event_scope(event_scope);
        let tool_regs = self
            .agent_tool_registries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let wake_sinks = self
            .learning_wake_sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut config = self.config.clone();
        if let Some(names) = &mut config.names {
            let actor = config
                .subject_registry
                .active_ref(&next_scoped_rt.actor_subject_id)?;
            names.runtime.actor_subject_id = names
                .registry
                .instance_by_owner_component(&actor.subject_id, actor.incarnation)?
                .subject_id;
            names
                .runtime
                .relationship_scope
                .clone_from(&next_scoped_rt.relationship_scope);
        }
        Ok(Arc::new(MemoryRuntime {
            config: MemoryRuntimeConfig {
                scoped_runtime: next_scoped_rt,
                subject_cognition: None,
                subject_model_transport: None,
                scope: next_scope,
                platform: store.clone().into_arc(),
                store_platform: Some(store),
                ..config
            },
            capabilities: self.capabilities.clone(),
            runtime_skill_materializer_resolver: self.runtime_skill_materializer_resolver.clone(),
            lifecycle: RuntimeLifecycleEngine,
            agent_tool_registries: Mutex::new(tool_regs),
            last_conversation_id: Mutex::new(Some(conversation_id)),
            governance_current_binding: Arc::clone(&self.governance_current_binding),
            learning_wake_sinks: Mutex::new(wake_sinks),
            last_idle_cycle_disposition: AtomicU8::new(
                self.last_idle_cycle_disposition.load(Ordering::Relaxed),
            ),
            perception: Default::default(),
        }))
    }
}

fn read_scheduling_job(
    store: &crate::store_internal::StorePlatform,
    id: &str,
) -> Result<Box<PostTurnGovernanceJob>> {
    read_governance_job(store, id)?
        .map(Box::new)
        .ok_or_else(|| {
            Error::conflict(
                "post_turn_governance_job_discovery",
                "scheduling reference points to a missing governance job",
            )
        })
}

#[cfg(test)]
#[test]
fn cross_scope_governance_keeps_committed_relationship_and_worker_principal() {
    use bm_core::memory::{CanonicalTurnDelta, ConversationScope};

    let profile = match std::env::consts::OS {
        "macos" => ProfileId::DesktopMacosEmbeddedSdk,
        "windows" => ProfileId::DesktopWindowsEmbeddedSdk,
        "linux" => ProfileId::DesktopLinuxEmbeddedSdk,
        os => panic!("unsupported test host {os}"),
    };
    let store = crate::MemoryStoreHandle::open_in_memory(
        crate::StoreBackendConfig::in_memory(profile).unwrap(),
    )
    .unwrap();
    let identity = MemoryIdentity::new("agent-scope", "owner-scope").unwrap();
    let worker = Arc::new(
        MemoryRuntime::builder()
            .identity(identity.clone())
            .scope(MemoryScope::new("cli", "worker-chat").unwrap())
            .store(store.clone())
            .build()
            .unwrap(),
    );
    let source_actor = bm_core::memory::primary_human_subject_id("owner-scope");
    let mut source_scope = worker.scoped_runtime().clone();
    source_scope.actor_subject_id = source_actor.clone();
    source_scope.relationship_scope = Some(RelationshipScope {
        relationship_id: "explicit-source-relation".to_owned(),
        channel: "web".to_owned(),
        conversation_id: Some("source-chat".to_owned()),
    });
    let producer = MemoryRuntime::builder()
        .identity(identity)
        .scope(MemoryScope::new("web", "source-chat").unwrap())
        .scoped_runtime(source_scope)
        .store(store)
        .build()
        .unwrap();
    let source = CanonicalTurnDelta {
        turn_id: "source-turn".to_owned(),
        conversation: ConversationScope {
            channel: "web".to_owned(),
            chat_id: "source-chat".to_owned(),
            conversation_id: Some("source-chat".to_owned()),
        },
        subject: producer.subject_id().to_owned(),
        delivery_status: crate::MemoryTurnDeliveryStatus::Delivered,
        source: crate::MemoryTurnSource {
            ingress: crate::IngressKind::User,
            channel: "web".to_owned(),
            provider: None,
            protocol: crate::MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: Some(bm_core::memory::ActorAttribution {
            speaker_id: source_actor.clone(),
            actor_subject_id: Some(source_actor.clone()),
            ..bm_core::memory::ActorAttribution::for_subject(producer.subject_id())
        }),
        input_messages: vec![crate::TranscriptInputMessage::user(
            "Keep this fact for the web conversation",
        )],
        assistant_messages: vec![crate::TranscriptAssistantMessage::complete(
            crate::TranscriptInputMessage::assistant("The fact is recorded"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    producer
        .finalize_turn(crate::MemoryTurnFinalizeRequest {
            turn: source,
            learning: crate::PostTurnLearningInputV3::empty(),
            pressure: crate::PressureLevel::Normal,
            mode_input: crate::RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    let job_identity = PostTurnGovernanceIdentityV2::new(
        producer.memory_space_id(),
        producer.subject_id(),
        "web",
        "source-chat",
        "source-chat",
        "source-turn",
    )
    .unwrap();
    let mut job = read_scheduling_job(
        worker.governance_discovery_store().unwrap(),
        &job_identity.job_id(),
    )
    .unwrap();
    let rebound = worker.runtime_for_subject_governance_job(&job).unwrap();
    assert_eq!(
        rebound.active_continuity_relationship_id(),
        Some("explicit-source-relation")
    );
    assert_eq!(rebound.scope().chat_id, "source-chat");
    let rebound_store = rebound.config.store_platform.as_ref().unwrap();
    let event_scope = rebound_store.config().event_scope();
    assert_eq!(event_scope.channel, "web");
    assert_eq!(event_scope.chat_id, "source-chat");
    assert_eq!(event_scope.conversation_id.as_deref(), Some("source-chat"));
    assert_eq!(
        rebound.scoped_runtime().actor_subject_id,
        worker.scoped_runtime().actor_subject_id
    );
    assert_ne!(rebound.scoped_runtime().actor_subject_id, source_actor);
    job.transcript_digest = format!("sha256:{}", "f".repeat(64));
    assert!(worker.runtime_for_subject_governance_job(&job).is_err());
}
