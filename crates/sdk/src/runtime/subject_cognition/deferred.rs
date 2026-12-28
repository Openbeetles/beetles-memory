//! Encrypted source references for host-owned delayed effects. No scheduler,
//! delivery permission, persistent activation state or replay cache lives here.
use super::deferred_codec::{
    check_deferred_source_lineage_in_storage, open_deferred_sources_in_storage,
    seal_deferred_sources_in_storage, MAX_SEALED_DEFERRED_SOURCES_BYTES,
};
use super::{denied, MemoryRuntime, Result, SubjectCognitionTurn, ToolCall};
pub use bm_core::memory::authorization::Destination as DeferredDestination;
use bm_core::memory::SubjectSoulSourceRefV1;
use serde::{Deserialize, Serialize};

/// The host must commit to the exact capability, binding epoch, recipient,
/// asset, canonical arguments and encoding version in payload_digest.
#[derive(Serialize)]
pub struct DeferredEffect<'a> {
    pub operation_id: &'a str,
    pub destination: &'a DeferredDestination,
    pub payload_digest: [u8; 32],
    pub not_before: u64,
    pub expires_at: u64,
}

/// Opaque, private host storage only. Not a bearer grant.
pub struct DeferredSourceProof(Vec<u8>);

impl DeferredSourceProof {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Bounded transport only. Authentication requires the mounted runtime.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_SEALED_DEFERRED_SOURCES_BYTES {
            return Err(denied());
        }
        Ok(Self(bytes.to_vec()))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lineage {
    issued_at: u64,
    sources: Vec<SubjectSoulSourceRefV1>,
}

pub(super) trait Attester {
    fn attest(&self, call: &ToolCall, effect: &DeferredEffect<'_>) -> Result<DeferredSourceProof>;
}

impl Attester for SubjectCognitionTurn<'_> {
    fn attest(&self, call: &ToolCall, effect: &DeferredEffect<'_>) -> Result<DeferredSourceProof> {
        if self.dependencies.ephemeral {
            return Err(denied());
        }
        self.policy.authorize_deferred(&self.scope, call, effect)?;
        self.model.check()?;
        let rt = self.runtime;
        let lease = self.budget.admit(rt, self.started)?;
        rt.execute_with_runtime_budget_lease(&lease, || {
            let now = rt.config.clock.now_secs();
            if now == 0 || now > effect.not_before {
                return Err(denied());
            }
            let aad = rt.deferred_binding(effect, self.scope.generation)?;
            let store = &rt.config.store_platform;
            let lineage = Lineage {
                issued_at: now,
                sources: self.lineage.read_sources()?,
            };
            check_deferred_source_lineage_in_storage(
                store.storage(),
                &lineage.sources,
                &rt.runtime_budget(),
                now,
            )?;
            let bytes = serde_json::to_vec(&lineage).map_err(|_| denied())?;
            seal_deferred_sources_in_storage(store.storage(), rt.memory_space_id(), &bytes, &aad)
                .map(DeferredSourceProof)
        })
        .map_err(|_| denied())
    }
}

impl MemoryRuntime {
    fn deferred_binding(&self, effect: &DeferredEffect<'_>, generation: u64) -> Result<Vec<u8>> {
        let canonical = |s: &str| {
            !s.is_empty() && s.len() <= 1024 && s.trim() == s && !s.chars().any(char::is_control)
        };
        let scope = self.scope();
        let mount = self.scoped_runtime();
        let registry = self.subject_registry();
        let valid = match effect.destination {
            DeferredDestination::Local => true,
            DeferredDestination::Conversation {
                channel_id,
                conversation_id,
                receiver,
            } => {
                canonical(channel_id)
                    && canonical(conversation_id)
                    && channel_id == &scope.channel
                    && conversation_id == scope.conversation_id_or_chat_id()
                    && registry.active_ref(&receiver.subject_id)? == *receiver
            }
            DeferredDestination::Tool(id)
            | DeferredDestination::Operator(id)
            | DeferredDestination::Provider(id)
            | DeferredDestination::PublicExport(id)
            | DeferredDestination::ControlledBackup(id) => canonical(id),
        };
        if !valid
            || !canonical(effect.operation_id)
            || effect.payload_digest == [0; 32]
            || effect.not_before >= effect.expires_at
            || effect.expires_at > i64::MAX as u64
        {
            return Err(denied());
        }
        serde_json::to_vec(&(
            "bm/deferred-source/1",
            effect,
            &self.config.subject_authority_stamp,
            mount,
            registry.active_ref(self.subject_id())?,
            registry.active_ref(&mount.actor_subject_id)?,
            generation,
            &scope.channel,
            &scope.chat_id,
            &scope.conversation_id,
        ))
        .map_err(|_| denied())
    }

    /// Recheck provenance only. The host must serialize cancellation with
    /// dispatch, verify activation, reauthorize the real target and deduplicate.
    pub fn check_deferred_sources(
        &self,
        effect: &DeferredEffect<'_>,
        proof: &DeferredSourceProof,
    ) -> Result<()> {
        self.verify_deferred(effect, proof).map_err(|_| denied())
    }

    fn verify_deferred(
        &self,
        effect: &DeferredEffect<'_>,
        proof: &DeferredSourceProof,
    ) -> Result<()> {
        self.ensure_subject_authority()?;
        self.ensure_visible("project", self.capabilities.projection)?;
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let now = self.config.clock.now_secs();
        let policy = &self.config.privacy_policy;
        if now == 0
            || now < effect.not_before
            || now >= effect.expires_at
            || !policy.prompt_projection_allowed
            || self
                .subject_registry()
                .learning_controls(self.subject_id())
                .idle_growth_block()
                .is_some()
        {
            return Err(denied());
        }
        let budget = super::CognitionBudget::new(&self.runtime_budget());
        budget.admit(self, now)?;
        let base = self.read_subject_soul_autonomous_planning_base("deferred_sources")?;
        if !self.allows_private_review(&base, now) {
            return Err(denied());
        }
        let store = &self.config.store_platform;
        let aad = self.deferred_binding(effect, base.generation)?;
        let bytes = open_deferred_sources_in_storage(
            store.storage(),
            self.memory_space_id(),
            proof.as_bytes(),
            &aad,
        )?;
        let lineage: Lineage = serde_json::from_slice(&bytes).map_err(|_| denied())?;
        if lineage.issued_at == 0
            || lineage.issued_at > effect.not_before
            || lineage.sources.iter().any(|s| {
                s.memory_space_id() != self.memory_space_id()
                    || s.subject_id() != self.config.subject_id
                    || base
                        .verified
                        .manifest
                        .as_ref()
                        .is_some_and(|m| m.source_review.withdrawn_sources.contains(s))
            })
        {
            return Err(denied());
        }
        check_deferred_source_lineage_in_storage(
            store.storage(),
            &lineage.sources,
            &self.runtime_budget(),
            now,
        )?;
        self.ensure_subject_authority()?;
        budget.admit(self, now)?;
        let finished = self.config.clock.now_secs();
        if finished < now || finished >= effect.expires_at {
            return Err(denied());
        }
        Ok(())
    }
}
