//! One synchronous private context. The trusted host owns the loop, capability
//! discovery, real execution and recovery. Neither prompts nor responses are
//! returned to the scheduler. No authority survives this borrow.
#[cfg(feature = "deferred-source-proof")]
mod deferred;
#[cfg(all(feature = "deferred-source-proof", not(feature = "target-esp")))]
#[allow(dead_code)]
pub(crate) mod deferred_codec;
#[cfg(feature = "deferred-source-proof")]
pub use deferred::{DeferredDestination, DeferredEffect, DeferredSourceProof};
mod tool;
pub use tool::{
    SubjectToolGuard, SubjectToolResult, SubjectToolResultKind, VerifiedSubjectEvidence,
};

#[derive(Default)]
pub(super) struct Dependencies {
    sources: Vec<bm_core::memory::SubjectSoulSourceRefV1>,
    pub(super) ephemeral: bool,
}

impl Dependencies {
    pub(super) fn check(&self, runtime: &MemoryRuntime) -> Result<()> {
        tool::recheck(runtime, &self.sources)
    }
}

use super::subject_authority::AuthorizedModel;
use super::{MemoryRuntime, MemoryRuntimeBuilder};
use crate::{
    Error, LlmHttpClient, LlmResponse, MemoryScope, Message, Result, StopReason,
    SubjectScopedRuntime, ToolCall, ToolSpec,
};
use bm_core::memory::authorization::SubjectRef;
use std::sync::Arc;

/// Authoritative mount identity for the trusted policy, never a tool grant.
pub struct SubjectCognitionScope<'a> {
    /// Opaque private reconciliation key. Neither a grant nor an action ID.
    pub attention_revision_id: Option<[u8; 32]>,
    pub subject: SubjectRef,
    pub actor: SubjectRef,
    pub generation: u64,
    pub mount: &'a SubjectScopedRuntime,
    pub scope: &'a MemoryScope,
}

/// The policy must fail closed on unknown destinations, sensitive arguments,
/// changed capabilities, revoked results or an invalid provider binding.
/// Revalidate dependencies against this turn's history even on retries.
/// Tool input must be strictly decoded under the same schema as execution
/// (including rejection of duplicate fields). The SDK checks object shape only.
pub enum SubjectCognitionBoundary<'a> {
    Model {
        history: &'a [Message],
        tools: &'a [ToolSpec],
    },
    Network {
        history: &'a [Message],
        tools: &'a [ToolSpec],
        url: &'a str,
    },
    Tool {
        history: &'a [Message],
        spec: &'a ToolSpec,
        call: &'a ToolCall,
    },
    Result {
        history: &'a [Message],
        call: &'a ToolCall,
        output: &'a str,
        kind: SubjectToolResultKind<'a>,
    },
    Finish {
        history: &'a [Message],
    },
}

/// Bind only a trusted, non-logging implementation. Scope all lookups to this
/// mount. An action requires host-side authorization and idempotency at its
/// irreversible boundary even after Memory has accepted the disclosure.
pub trait SubjectCognition {
    fn authorize(
        &self,
        scope: &SubjectCognitionScope<'_>,
        boundary: SubjectCognitionBoundary<'_>,
    ) -> Result<()>;
    /// Validate the exact mapping from this call to the approved operation.
    #[cfg(feature = "deferred-source-proof")]
    fn authorize_deferred(
        &self,
        _scope: &SubjectCognitionScope<'_>,
        _call: &ToolCall,
        _effect: &DeferredEffect<'_>,
    ) -> Result<()> {
        Err(denied())
    }
    fn run(&self, turn: &mut SubjectCognitionTurn<'_>) -> Result<()>;
}

pub(super) type Driver = Arc<dyn SubjectCognition + Send + Sync>;

impl MemoryRuntimeBuilder {
    pub fn subject_cognition(mut self, driver: Arc<dyn SubjectCognition + Send + Sync>) -> Self {
        self.subject_cognition = Some(driver);
        self
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SubjectCognitionStep {
    Tool,
    Finished,
}

enum State {
    Ready,
    Pending(ToolSpec, ToolCall),
    Finished(LlmResponse),
    Stopped,
}

// A turn may outlive multiple observations. Retain its limits, never the
// authority to use an earlier report for a later disclosure or write.
#[derive(Clone, Copy)]
pub(super) struct CognitionBudget {
    pub(super) limit: usize,
    pressure: crate::PressureLevel,
}

impl CognitionBudget {
    pub(super) fn new(report: &super::RuntimeBudgetReport) -> Self {
        Self {
            limit: report.projection_render_chars_for_request(0, None),
            pressure: report.resource_snapshot.pressure,
        }
    }

    pub(super) fn admit(
        self,
        runtime: &MemoryRuntime,
        started: u64,
    ) -> Result<super::RuntimeBudgetLease> {
        let env = crate::host_environment::resolve(
            runtime.config.host_environment_provider.as_ref(),
            runtime.config.clock.now_secs(),
        )
        .map_err(|_| denied())?;
        let authority = &runtime.config.runtime_budget_authority;
        // A caller-owned scope is binding. It cannot be replaced even when
        // another sample would allow the turn to proceed.
        let lease = runtime.acquire_runtime_budget_lease()?;
        let report = lease.report();
        let snapshot = &report.resource_snapshot;
        if runtime.config.clock.now_secs() < started
            || snapshot.stale
            || snapshot.unavailable_reason.is_some()
            || snapshot.pressure as u8 > self.pressure as u8
            || report.projection_render_chars_for_request(0, None) < self.limit
            || bm_core::memory::idle_resource_pressure_blocks_run(Some(snapshot), env.as_ref())
        {
            return Err(denied());
        }
        authority
            .validate_cached_admission(&report.report_id, super::current_resource_unix_secs())?;
        Ok(lease)
    }
}

pub struct SubjectCognitionTurn<'a> {
    scope: SubjectCognitionScope<'a>,
    lineage: &'a super::persona_learning::VerifiedPersonaEvidenceView,
    dependencies: &'a mut Dependencies,
    policy: &'a dyn SubjectCognition,
    model: &'a AuthorizedModel<'a>,
    http: &'a mut dyn LlmHttpClient,
    system: &'a str,
    history: Vec<Message>,
    ids: Vec<String>,
    state: State,
    budget: CognitionBudget,
    runtime: &'a MemoryRuntime,
    started: u64,
}

fn denied() -> Error {
    Error::conflict("subject_cognition", "private turn stopped")
}

impl<'a> SubjectCognitionTurn<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute(
        runtime: &'a MemoryRuntime,
        policy: &'a dyn SubjectCognition,
        model: &'a AuthorizedModel<'a>,
        http: &'a mut dyn LlmHttpClient,
        system: &'a str,
        generation: u64,
        attention_revision_id: Option<[u8; 32]>,
        lineage: &'a super::persona_learning::VerifiedPersonaEvidenceView,
        dependencies: &'a mut Dependencies,
        started: u64,
        budget: CognitionBudget,
    ) -> Result<LlmResponse> {
        let mount = runtime.scoped_runtime();
        let scope = SubjectCognitionScope {
            attention_revision_id,
            subject: runtime
                .subject_registry()
                .active_ref(runtime.subject_id())?,
            actor: runtime
                .subject_registry()
                .active_ref(&mount.actor_subject_id)?,
            generation,
            mount,
            scope: runtime.scope(),
        };
        let mut turn = Self {
            lineage,
            dependencies,
            runtime,
            policy,
            scope,
            model,
            http,
            system,
            started,
            history: Vec::new(),
            ids: Vec::new(),
            state: State::Ready,
            budget,
        };
        budget.admit(runtime, started)?;
        model.check()?;
        policy.run(&mut turn)?;
        turn.check(SubjectCognitionBoundary::Finish {
            history: &turn.history,
        })?;
        match turn.state {
            State::Finished(answer) => Ok(answer),
            _ => Err(denied()),
        }
    }

    pub fn scope(&self) -> &SubjectCognitionScope<'_> {
        &self.scope
    }

    fn check(&self, boundary: SubjectCognitionBoundary<'_>) -> Result<()> {
        self.model.check()?;
        self.dependencies.check(self.runtime)?;
        self.policy.authorize(&self.scope, boundary)?;
        self.dependencies.check(self.runtime)?;
        self.budget.admit(self.runtime, self.started)?;
        // The host policy may have waited or observed a concurrent withdrawal.
        self.model.check()
    }

    /// Supply the current authorized schemas on every step. The model client
    /// receives no synthetic user input. A tool step must be resolved exactly
    /// once before continuing. Any failed step permanently stops this borrow.
    pub fn chat(&mut self, tools: &[ToolSpec]) -> Result<SubjectCognitionStep> {
        if !matches!(
            std::mem::replace(&mut self.state, State::Stopped),
            State::Ready
        ) {
            return Err(denied());
        }
        let mut remaining = self
            .budget
            .limit
            .saturating_sub(self.system.chars().count());
        for part in self
            .history
            .iter()
            .map(|m| m.content.as_str())
            .chain(tools.iter().flat_map(|t| {
                [
                    t.name.as_str(),
                    t.description.as_str(),
                    t.parameters_json.as_ref(),
                ]
            }))
        {
            remaining = remaining
                .checked_sub(part.chars().count())
                .ok_or_else(denied)?;
        }
        let mut names = std::collections::BTreeSet::new();
        if tools
            .iter()
            .any(|t| t.name.trim().is_empty() || !names.insert(&t.name))
        {
            return Err(denied());
        }
        self.check(SubjectCognitionBoundary::Model {
            history: &self.history,
            tools,
        })?;
        let dependencies = &self.dependencies;
        let history = &self.history;
        let policy = self.policy;
        let scope = &self.scope;
        let runtime = self.runtime;
        let budget = self.budget;
        let started = self.started;
        let mut answer =
            self.model
                .cognition_chat(self.http, self.system, &self.history, tools, &|url| {
                    policy.authorize(
                        scope,
                        SubjectCognitionBoundary::Network {
                            url,
                            history,
                            tools,
                        },
                    )?;
                    dependencies.check(runtime)?;
                    budget.admit(runtime, started).map(drop)
                })?;
        self.model.check()?;
        if answer.is_complete_text() {
            self.state = State::Finished(answer);
            return Ok(SubjectCognitionStep::Finished);
        }
        let mut calls = answer.tool_calls.take().ok_or_else(denied)?;
        if answer.stop_reason != StopReason::ToolUse || calls.len() != 1 {
            return Err(denied());
        }
        let call = calls.pop().ok_or_else(denied)?;
        let spec = tools
            .iter()
            .find(|t| t.name == call.name)
            .ok_or_else(denied)?;
        if call.id.trim().is_empty()
            || self.ids.contains(&call.id)
            || call.id.len().saturating_add(call.input.len()) > self.budget.limit
            || !serde_json::from_str::<serde_json::Value>(&call.input).is_ok_and(|v| v.is_object())
        {
            return Err(denied());
        }
        self.ids.push(call.id.clone());
        self.state = State::Pending(spec.clone(), call);
        Ok(SubjectCognitionStep::Tool)
    }

    /// Dispatch only the accepted model call, never a caller-supplied substitute.
    /// The host must verify its schema, current permission, target, arguments
    /// and durable effect identity before acting. Unknown outcome => error.
    /// The trusted model adapter receives assistant {id,name,input} and tool
    /// {id,result} JSON envelopes; input and result are the original strings.
    pub fn with_tool(
        &mut self,
        execute: impl FnOnce(&ToolCall, &SubjectToolGuard<'_>) -> Result<SubjectToolResult>,
    ) -> Result<()> {
        let State::Pending(spec, call) = std::mem::replace(&mut self.state, State::Stopped) else {
            return Err(denied());
        };
        let check = |boundary: SubjectCognitionBoundary<'_>| self.check(boundary);
        let guard = SubjectToolGuard::new(
            #[cfg(feature = "deferred-source-proof")]
            self,
            self.runtime,
            &check,
            &self.history,
            self.budget.limit,
            &spec,
            &call,
        );
        guard.check()?;
        let (output, source, ephemeral) = guard.resolve(execute(&call, &guard)?)?;
        if let Some(source) = source {
            if !self.dependencies.sources.contains(&source) {
                // Reserve against the entire inherited lineage before allowing
                // another model call. Only this turn's reads need live rechecks.
                self.lineage.mark_sources(std::slice::from_ref(&source))?;
                self.dependencies.sources.push(source);
            }
        }
        self.dependencies.ephemeral |= ephemeral;
        self.history.push(Message {
            role: "assistant".into(),
            content: serde_json::json!({"id":call.id,"name":call.name,"input":call.input})
                .to_string(),
        });
        self.history.push(Message {
            role: "tool".into(),
            content: serde_json::json!({"id":call.id,"result":output}).to_string(),
        });
        self.state = State::Ready;
        Ok(())
    }
}
