//! A real signed turn decides privately, then a different client receives only
//! the authorized model input on a fresh mount. No raw store access.
use super::*;
use bm_sdk::{
    AutonomyIdleDisposition, GovernanceCommitAuthority, HumanSoulLifecycleConfirmationV1,
    LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, MemoryIdleSelfRuntimeRequest,
    MemoryStoreHandle, Message, StopReason, SubjectDescriptor, SubjectRegistry,
    SubjectSoulExpectedStateV1, SubjectSoulLifecycleActionV1, SubjectSoulLifecycleAuthorityV1,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulTerminalActionV1,
    ToolChoicePolicy, ToolSpec,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(super) const REVISION: u64 = 1_800_015_000;
pub(crate) const DUE: u64 = REVISION + 86_400;
pub(super) const UNRELATED: &str = "organize yesterday's notes";
const INITIAL: &str = "private-draft-184 consider a question tomorrow";
const ONE: &str = "private-note-521 check how the new leaf unfurls";
const TWO: &str = "private-note-934 revisit the compilation warnings";
const RELEASE: &str = r#"{"review":{"action":"release"}}"#;
const LATER: &str = r#"{"review":{"action":"reschedule","after_secs":3600}}"#;

fn field<'a>(prompt: &'a str, prefix: &str) -> Option<&'a str> {
    let mut lines = prompt.lines().filter_map(|line| line.strip_prefix(prefix));
    let value = lines.next();
    assert!(lines.next().is_none());
    value
}

fn private_focus(prompt: &str) -> Option<String> {
    field(prompt, "Private focus: ").map(|raw| serde_json::from_str(raw).unwrap())
}

pub(super) struct PostReply {
    revision: Option<String>,
    turns: AtomicUsize,
    clock: Arc<AtomicU64>,
    delay: u64,
}

impl PostReply {
    pub(super) fn new(revision: Option<&str>, clock: Arc<AtomicU64>, delay: u64) -> Self {
        Self {
            revision: revision.map(str::to_owned),
            turns: AtomicUsize::new(0),
            clock,
            delay,
        }
    }

    pub(super) fn respond(&self, input: &str) -> String {
        let state = field(input, "Review state: ");
        if field(input, "Trigger: ") == Some("IdleTick") {
            assert_ne!(state, Some("due"));
            assert!(private_focus(input).is_none());
            return "{}".into();
        }
        assert_eq!(field(input, "Trigger: "), Some("PostReply"));
        let step = self.turns.fetch_add(1, Ordering::SeqCst);
        let Some(revision) = self.revision.as_deref() else {
            assert_eq!(state, Some("available"));
            return "{}".into();
        };
        let focus = if step == 0 {
            assert_eq!(state, Some("available"));
            assert!(private_focus(input).is_none());
            INITIAL
        } else {
            assert_eq!(state, Some("scheduled"));
            assert_eq!(private_focus(input).as_deref(), Some(INITIAL));
            self.clock.fetch_add(self.delay, Ordering::SeqCst);
            revision
        };
        serde_json::json!({"review":{"action":"revisit","focus":focus,"after_secs":86400}})
            .to_string()
    }

    pub(super) fn assert_revision(&self) {
        assert_eq!(self.turns.load(Ordering::SeqCst), 2);
    }
}

pub(super) fn registry() -> SubjectRegistry {
    let mut registry = SubjectRegistry::single_agent_default("idle-owner", "idle-agent").unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona("sibling", "Sibling"))
        .unwrap();
    registry
}

pub(crate) struct Fixture {
    #[cfg(feature = "sqlite-store")]
    root: std::path::PathBuf,
    #[cfg(not(feature = "sqlite-store"))]
    store: MemoryStoreHandle,
}

#[cfg(feature = "sqlite-store")]
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

impl Fixture {
    #[cfg(all(feature = "sqlite-store", feature = "deferred-source-proof"))]
    pub(crate) fn sqlite_path(&self) -> std::path::PathBuf {
        self.root.join("memory.sqlite")
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn store(&self) -> MemoryStoreHandle {
        support::open_memory_store(
            StoreBackendConfig::sqlite(
                self.root.join("memory.sqlite"),
                support::host_test_profile(),
            )
            .unwrap(),
        )
        .unwrap()
    }

    #[cfg(not(feature = "sqlite-store"))]
    pub(crate) fn store(&self) -> MemoryStoreHandle {
        self.store.clone()
    }

    pub(crate) fn mount(&self, at: u64) -> Arc<MemoryRuntime> {
        self.scoped(
            at,
            "idle-contract",
            &bm_sdk::default_agent_subject_id("idle-agent"),
        )
    }

    pub(crate) fn scoped(&self, at: u64, chat: &str, subject: &str) -> Arc<MemoryRuntime> {
        self.scoped_clock(support::fixed_clock(at), chat, subject)
    }

    fn scoped_clock(
        &self,
        clock: Arc<dyn bm_sdk::MemoryClock>,
        chat: &str,
        subject: &str,
    ) -> Arc<MemoryRuntime> {
        let mut cap = MemoryCapabilityPolicy::strict_profile();
        cap.maintenance_enabled = true;
        Arc::new(
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
                .scope(MemoryScope::new("local", chat).unwrap())
                .subject_id(subject)
                .store(self.store())
                .clock(clock)
                .capability_policy(cap)
                .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
                .build()
                .unwrap(),
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct Seed<'a> {
    pub(super) delay: u64,
    pub(super) fixture: &'a Fixture,
    pub(super) subject: &'a str,
    pub(super) revision: Option<&'a str>,
}

pub(crate) fn seed(revision: Option<&str>) -> Fixture {
    seed_delayed(revision, 0)
}

fn seed_delayed(revision: Option<&str>, delay: u64) -> Fixture {
    #[cfg(feature = "sqlite-store")]
    let fixture = {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "bm-concern-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        Fixture { root }
    };
    #[cfg(not(feature = "sqlite-store"))]
    let fixture = Fixture {
        store: support::open_memory_store(
            StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
        )
        .unwrap(),
    };
    seed_registered(&fixture, revision, delay);
    fixture
}

fn seed_registered(fixture: &Fixture, revision: Option<&str>, delay: u64) {
    run_idle_scenario(
        false,
        Some(Seed {
            fixture,
            delay,
            revision,
            subject: &bm_sdk::default_agent_subject_id("idle-agent"),
        }),
        Some(900),
    );
}

pub(crate) fn recreate_and_seed(fixture: &Fixture, focus: &str) {
    let store = fixture.store();
    let root = store
        .subject_authority_root(&bm_sdk::default_memory_space_id("idle-owner"))
        .unwrap()
        .unwrap();
    let id = root
        .registry
        .active_ref(&bm_sdk::default_agent_subject_id("idle-agent"))
        .unwrap();
    let original = root.registry.subject(&id.subject_id).unwrap().clone();
    let mut registry = root.registry.clone();
    let graph = bm_sdk::SubjectRelationshipGraph::single_agent_default(&registry).unwrap();
    registry.retire_with_relationships(&id, &graph).unwrap();
    let root = store
        .compare_exchange_subject_registry(&root, registry)
        .unwrap();
    let mut registry = root.registry.clone();
    registry.recreate_subject(&id, original).unwrap();
    store
        .compare_exchange_subject_registry(&root, registry)
        .unwrap();
    drop(store);
    seed_registered(fixture, Some(focus), 0);
}

// This consumer receives neither the seeding model nor the group label. It
// extracts the private field strictly from the actual authorized model call.
struct Reader<'a> {
    response: Option<&'a str>,
    received: Mutex<Vec<String>>,
    clock: Option<Arc<AtomicU64>>,
}

impl<'a> Reader<'a> {
    fn new(response: &'a str) -> Self {
        Self {
            response: Some(response),
            received: Mutex::new(Vec::new()),
            clock: None,
        }
    }
    fn received(&self) -> Vec<String> {
        std::mem::take(&mut *self.received.lock().unwrap())
    }
}

impl LlmClient for Reader<'_> {
    fn model_compat(&self) -> LlmModelCompat {
        LlmModelCompat::default()
    }

    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        _: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        let prompt = &messages[0].content;
        let revision;
        let strategy;
        let content = if system.contains("inward autonomy runtime") {
            assert_eq!(field(prompt, "Trigger: "), Some("IdleTick"));
            assert!(field(prompt, "Latest user: ").is_none());
            if field(prompt, "Review state: ") == Some("due") {
                let focus = private_focus(prompt).expect("due judgment needs its own focus");
                let answer = match self.response {
                    Some(reply) => reply,
                    None => {
                        // Apply one blind rewrite, then verify its effect on the next day.
                        revision = serde_json::json!({"review": {
                            "action": "revisit",
                            "focus": format!("Still considering {focus}"),
                            "after_secs": 86400
                        }})
                        .to_string();
                        revision.as_str()
                    }
                };
                if let Some(clock) = &self.clock {
                    clock.fetch_add(7, Ordering::SeqCst);
                }
                self.received.lock().unwrap().push(focus);
                answer
            } else {
                assert!(private_focus(prompt).is_none());
                "{}"
            }
        } else {
            assert!(private_focus(prompt).is_none());
            if system.contains("private autonomy strategy") {
                assert!(prompt.contains(UNRELATED));
                strategy = strategy_response(UNRELATED, Some(900));
                strategy.as_str()
            } else if system.contains("private world-sense") {
                r#"{"current_scene":"quiet host","body_state":"nominal","social_field":"owner idle","world_changes":"none","external_focus":"none"}"#
            } else {
                "null"
            }
        };
        Ok(LlmResponse {
            content: content.to_owned(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

fn judge(
    runtime: &MemoryRuntime,
    reader: &Reader<'_>,
    authority: Option<&dyn GovernanceCommitAuthority>,
) -> Result<bm_sdk::MemoryIdleSelfRuntimeReport> {
    runtime.run_idle_self_runtime_tick_with_authority(
        &mut support::StaticHttpClient,
        reader,
        MemoryIdleSelfRuntimeRequest::default(),
        authority,
    )
}

pub(crate) fn tick(runtime: &MemoryRuntime, response: &str) -> Vec<String> {
    let reader = Reader::new(response);
    judge(runtime, &reader, None).unwrap();
    reader.received()
}

fn check_public(runtime: &MemoryRuntime) {
    let output = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: String::new(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let public = format!(
        "{:?} {} {} {} {} {:?}",
        output.provider_payload(),
        output.report().ui_api_projection(),
        output.report().operator_projection(),
        output.report().shared_fact_projection(),
        output.report().gateway_audit().block,
        runtime.read_autonomy_cadence().unwrap()
    );
    for marker in [INITIAL, ONE, TWO] {
        assert!(!public.contains(marker));
    }
}

#[test]
fn signed_turn_focus_survives_unrelated_refresh_and_overnight_reopen() {
    let reader = Reader {
        response: None,
        received: Mutex::new(Vec::new()),
        clock: None,
    };
    let a = seed(Some(ONE));
    let b = seed(Some(TWO));
    let control = seed(None);
    let mut answers = Vec::new();
    let mut following_day = Vec::new();
    for fixture in [&a, &b, &control] {
        // First decision was due now. The revision replaced that deadline.
        assert!(tick(&fixture.mount(DUE - 15_000), RELEASE).is_empty());
        let runtime = fixture.mount(DUE);
        check_public(&runtime);
        judge(&runtime, &reader, None).unwrap();
        answers.push(reader.received());
        drop(runtime);
        following_day.push(tick(&fixture.mount(DUE + 86_400), RELEASE));
        assert!(tick(&fixture.mount(DUE + 172_800), RELEASE).is_empty());
    }
    assert_eq!(answers, [vec![ONE], vec![TWO], vec![]]);
    assert_eq!(
        following_day,
        [
            vec![format!("Still considering {ONE}")],
            vec![format!("Still considering {TWO}")],
            vec![]
        ]
    );
}

#[test]
fn failed_commit_and_silence_preserve_focus_until_explicit_release() {
    struct Interrupt;
    impl GovernanceCommitAuthority for Interrupt {
        fn commit(&self, _: &mut dyn FnMut() -> Result<()>) -> Result<()> {
            Err(bm_sdk::Error::conflict(
                "interrupted_review",
                "lost before commit",
            ))
        }
    }
    let fixture = seed(Some(ONE));
    let reader = Reader::new(RELEASE);
    let result = judge(&fixture.mount(DUE), &reader, Some(&Interrupt));
    assert!(matches!(result, Err(e) if e.stage() == "interrupted_review"));
    assert_eq!(reader.received(), [ONE]);
    assert_eq!(tick(&fixture.mount(DUE), "{}"), [ONE]);
    assert_eq!(tick(&fixture.mount(DUE + 900), LATER), [ONE]);
    assert!(tick(&fixture.mount(DUE + 1800), RELEASE).is_empty());
    assert_eq!(tick(&fixture.mount(DUE + 4500), RELEASE), [ONE]);
    assert!(tick(&fixture.mount(DUE + 86_400), RELEASE).is_empty());
}

#[test]
fn earlier_plan_cannot_erase_a_concurrent_reschedule() {
    struct Race<'a>(&'a MemoryRuntime, AtomicBool);
    impl GovernanceCommitAuthority for Race<'_> {
        fn commit(&self, operation: &mut dyn FnMut() -> Result<()>) -> Result<()> {
            assert_eq!(tick(self.0, LATER), [ONE]);
            self.1.store(true, Ordering::SeqCst);
            operation()
        }
    }
    let fixture = seed(Some(ONE));
    let other = fixture.mount(DUE);
    let hook = Race(&other, AtomicBool::new(false));
    let reader = Reader::new(RELEASE);
    let result = judge(&fixture.mount(DUE), &reader, Some(&hook));
    assert!(hook.1.load(Ordering::SeqCst));
    assert!(result.is_err());
    assert_eq!(reader.received(), [ONE]);
    drop(other);
    assert!(tick(&fixture.mount(DUE + 900), RELEASE).is_empty());
    assert_eq!(tick(&fixture.mount(DUE + 3600), RELEASE), [ONE]);
}

#[test]
fn active_subjects_in_the_same_conversation_resume_only_their_own_focus() {
    let fixture = seed(Some(ONE));
    run_idle_scenario(
        false,
        Some(Seed {
            fixture: &fixture,
            revision: Some(TWO),
            delay: 0,
            subject: "sibling",
        }),
        Some(900),
    );
    let sibling = fixture.scoped(DUE, "idle-contract", "sibling");
    assert_eq!(tick(&sibling, RELEASE), [TWO]);
    drop(sibling);
    assert_eq!(tick(&fixture.mount(DUE), RELEASE), [ONE]);
}

#[test]
fn different_subject_or_chat_cannot_read_or_consume_focus() {
    let fixture = seed(Some(TWO));
    let sibling = fixture.scoped(DUE, "idle-contract", "sibling");
    let reader = Reader::new(RELEASE);
    assert_eq!(
        judge(&sibling, &reader, None).unwrap().disposition,
        AutonomyIdleDisposition::SkippedDisabled
    );
    assert!(reader.received().is_empty());
    let other = fixture.scoped(
        DUE,
        "other-chat",
        &bm_sdk::default_agent_subject_id("idle-agent"),
    );
    assert!(tick(&other, RELEASE).is_empty());
    // The same subject's unrelated work can impose shared cooldown.
    assert_eq!(tick(&fixture.mount(DUE + 900), RELEASE), [TWO]);
}

#[test]
fn explicit_relationship_cannot_inherit_the_default_mounts_private_concern() {
    let fixture = seed(Some(ONE));
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    let relationship = bm_core::memory::RelationshipScope {
        relationship_id: "relationship:distinct".into(),
        channel: "local".into(),
        conversation_id: Some("idle-contract".into()),
    };
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("local", "idle-contract").unwrap())
        .scoped_runtime(
            bm_sdk::SubjectScopedRuntime::single_agent_default(
                "idle-owner",
                "idle-agent",
                Some(relationship),
            )
            .unwrap(),
        )
        .store(fixture.store())
        .clock(support::fixed_clock(DUE))
        .capability_policy(cap)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    let reader = Reader::new(RELEASE);
    assert_eq!(
        judge(&runtime, &reader, None).unwrap().disposition,
        AutonomyIdleDisposition::Executed
    );
    assert!(reader.received().is_empty());
    drop(runtime);
    assert_eq!(tick(&fixture.mount(DUE + 900), RELEASE), [ONE]);
}

#[test]
fn withdrawing_the_revision_source_blocks_review_after_reopen() {
    let fixture = seed(Some(TWO));
    let runtime = fixture.mount(DUE - 100);
    withdraw(&runtime);
    drop(runtime);
    assert!(tick(&fixture.mount(DUE), RELEASE).is_empty());
}

#[test]
fn reset_prevents_old_focus_recovery() {
    let fixture = seed(Some(ONE));
    let runtime = fixture.mount(DUE - 100);
    reset(&runtime);
    drop(runtime);
    assert!(tick(&fixture.mount(DUE), RELEASE).is_empty());
}

#[test]
fn decision_time_post_reply_revision_uses_completion() {
    let fixture = seed_delayed(Some(ONE), 7);
    assert_eq!(
        super::super::subject_turn::review_at(&fixture, DUE),
        Some(DUE + 7)
    );
    assert_eq!(tick(&fixture.mount(DUE + 7), RELEASE), [ONE]);
}

#[test]
fn decision_time_idle_reschedule_uses_completion() {
    let fixture = seed(Some(ONE));
    let now = Arc::new(AtomicU64::new(DUE));
    let runtime = fixture.scoped_clock(
        Arc::new(MutableClock(now.clone())),
        "idle-contract",
        &bm_sdk::default_agent_subject_id("idle-agent"),
    );
    let reader = Reader {
        clock: Some(now),
        ..Reader::new(LATER)
    };
    judge(&runtime, &reader, None).unwrap();
    assert_eq!(reader.received(), [ONE]);
    drop(runtime);
    assert_eq!(
        super::super::subject_turn::review_at(&fixture, DUE + 3600),
        Some(DUE + 3607)
    );
    assert_eq!(tick(&fixture.mount(DUE + 3607), RELEASE), [ONE]);
}

pub(crate) fn withdraw(runtime: &MemoryRuntime) {
    runtime
        .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "local".into(),
            conversation_id: "idle-contract".into(),
            turn_id: Some(format!("{}-turn-2", runtime.subject_id())),
            transition: bm_sdk::TranscriptLifecycleTransition::Mask,
            reason: "withdraw private revision source".into(),
        })
        .unwrap();
}

#[cfg(feature = "deferred-source-proof")]
pub(crate) fn delete_raw(runtime: &MemoryRuntime) {
    runtime
        .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "local".into(),
            conversation_id: "idle-contract".into(),
            turn_id: Some(format!("{}-turn-2", runtime.subject_id())),
            transition: bm_sdk::TranscriptLifecycleTransition::DeleteRaw,
            reason: "delete raw private revision source".into(),
        })
        .unwrap();
}

pub(crate) fn reset(runtime: &MemoryRuntime) {
    let SubjectSoulReadOutcomeV1::Verified { view } = runtime
        .read_subject_soul(SubjectSoulReadRequestV1 {
            target_subject_id: runtime.subject_id().into(),
            selector: SubjectSoulReadSelectorV1::Current,
            view: SubjectSoulReadViewV1::OperatorSafe,
        })
        .unwrap()
    else {
        panic!("expected active subject")
    };
    runtime
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "focus-reset".into(),
            target_subject_id: runtime.subject_id().into(),
            expected_state: SubjectSoulExpectedStateV1::Exact {
                generation: view.generation,
                revision: view.revision,
                lifecycle_state: view.state,
                head_digest: view.head_digest,
                manifest_digest: view.manifest_digest,
            },
            authority: SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id: bm_sdk::system_governor_subject_id("idle-owner"),
                human_confirmation: HumanSoulLifecycleConfirmationV1 {
                    human_subject_id: bm_sdk::primary_human_subject_id("idle-owner"),
                    target_subject_id: runtime.subject_id().into(),
                    expected_generation: view.generation,
                    action: SubjectSoulTerminalActionV1::Reset,
                    reason_code: "explicit_reset".into(),
                    confirmed_at: DUE - 100,
                    evidence_digest: "d".repeat(64),
                },
            },
            action: SubjectSoulLifecycleActionV1::Reset {
                reason_code: "explicit_reset".into(),
            },
        })
        .unwrap();
}
