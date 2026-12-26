use std::collections::{BTreeSet, HashSet};
use std::sync::{Mutex, MutexGuard};

use super::*;

/// Two-tier coordinator enforcing strict lock hierarchy:
/// `mutation_gate -> state -> store` (`state` is never held across Store I/O).
#[derive(Default)]
pub(crate) struct PerceptionStateCoordinator {
    mutation_gate: Mutex<()>,
    state: Mutex<RuntimePerceptionState>,
}

impl PerceptionStateCoordinator {
    pub(crate) fn from_state(state: RuntimePerceptionState) -> Self {
        Self {
            mutation_gate: Mutex::new(()),
            state: Mutex::new(state),
        }
    }

    pub(crate) fn lock_mutation_gate(&self) -> Result<MutexGuard<'_, ()>> {
        self.mutation_gate.lock().map_err(|_| {
            Error::config(
                "perception_runtime",
                "perception mutation gate lock is poisoned",
            )
        })
    }

    pub(crate) fn lock_state(&self) -> Result<MutexGuard<'_, RuntimePerceptionState>> {
        self.state
            .lock()
            .map_err(|_| Error::config("perception_runtime", "perception state lock is poisoned"))
    }

    pub(crate) fn lock_state_unpoisoned(&self) -> (MutexGuard<'_, RuntimePerceptionState>, bool) {
        match self.state.lock() {
            Ok(guard) => (guard, false),
            Err(poisoned) => (poisoned.into_inner(), true),
        }
    }
}

pub(super) struct VisualSourceAuthCheck {
    pub(super) scope: PerceptionScope,
    pub(super) source_key: PerceptionSourceKey,
    pub(super) source_kind: PerceptionSourceKind,
    pub(super) revoke_epoch: u64,
    pub(super) authorization_generation: u64,
    pub(super) retention: PerceptionRetentionCeiling,
}

pub(super) struct PreparedSourceRevocation {
    pub(super) identity: SourceIdentity,
    pub(super) prior_generation: u64,
    pub(super) new_epoch: u64,
}

impl RuntimePerceptionState {
    pub(super) fn plan_authorize_source(
        &self,
        handle: &PerceptionHostHandle,
        authorization: &VisualSourceAuthorization,
    ) -> Result<SourceIdentity> {
        self.validate_handle(handle)?;
        let key = &authorization.source_key;
        valid_id(&key.source_id, "source_id")?;
        if key.host_id != handle.host_id
            || key.device_id != handle.device_id
            || key.source_generation == 0
            || authorization.authorization_generation == 0
            || !authorization.user_consent_attested
            || authorization.source_kind == PerceptionSourceKind::HostStructuredObservation
        {
            return Err(invalid(
                "visual source authorization lacks trusted host consent",
            ));
        }
        match authorization.source_kind {
            PerceptionSourceKind::HumanUserSharedMedia => {
                let binding = authorization.user_attachment.as_ref().ok_or_else(|| {
                    invalid("user-shared visual lacks canonical attachment binding")
                })?;
                valid_id(&binding.turn_id, "turn_id")?;
                valid_id(&binding.message_id, "message_id")?;
                valid_id(&binding.attachment_id, "attachment_id")?;
                if binding.user_message.role != "user"
                    || binding.user_message.authority
                        != bm_core::memory::MemoryEvidenceAuthority::UserAsserted
                    || binding.media_sha256.is_empty()
                    || binding
                        .media_sha256
                        .iter()
                        .any(|digest| !valid_sha256(digest))
                    || authorization
                        .audio_free_video_sha256
                        .as_ref()
                        .is_some_and(|digest| !valid_sha256(digest))
                {
                    return Err(invalid(
                        "user visual attachment is not a canonical user ingress",
                    ));
                }
            }
            PerceptionSourceKind::HostVisualObservation => {
                if authorization.user_attachment.is_some()
                    || authorization
                        .audio_free_video_sha256
                        .as_ref()
                        .is_some_and(|digest| !valid_sha256(digest))
                {
                    return Err(invalid(
                        "camera authorization contains invalid attachment or video proof",
                    ));
                }
            }
            PerceptionSourceKind::HostStructuredObservation => unreachable!(),
        }
        let identity = SourceIdentity::from_key(key);
        if let Some(epoch) = self.sources.get(&identity) {
            if key.source_generation < epoch.generation
                || (epoch.revoked && key.source_generation <= epoch.generation)
                || authorization.revoke_epoch != epoch.revoke_epoch
            {
                return Err(invalid(
                    "visual source authorization uses a revoked generation",
                ));
            }
        }
        if self.source_authorizations.contains_key(&identity) {
            return Err(invalid(
                "visual source authorization is immutable until revocation",
            ));
        }
        Ok(identity)
    }

    pub(super) fn apply_authorize_source(
        &mut self,
        identity: SourceIdentity,
        authorization: VisualSourceAuthorization,
    ) {
        self.source_authorizations.insert(identity, authorization);
    }

    pub(super) fn plan_revoke_source(
        &self,
        handle: &PerceptionHostHandle,
        source_id: &str,
    ) -> Result<PreparedSourceRevocation> {
        self.validate_handle(handle)?;
        valid_id(source_id, "source_id")?;
        let identity = SourceIdentity {
            host_id: handle.host_id.clone(),
            device_id: handle.device_id.clone(),
            source_id: source_id.to_string(),
        };
        let (prior_generation, new_epoch) = self.sources.get(&identity).map_or((0, 1), |source| {
            (source.generation, source.revoke_epoch.saturating_add(1))
        });
        Ok(PreparedSourceRevocation {
            identity,
            prior_generation,
            new_epoch,
        })
    }

    pub(super) fn plan_clear_session(&self) -> Vec<VisualSourceRevocation> {
        let mut revoked = self
            .sources
            .iter()
            .map(|(key, source)| VisualSourceRevocation {
                host_id: key.host_id.clone(),
                device_id: key.device_id.clone(),
                source_id: key.source_id.clone(),
                prior_source_generation: source.generation,
                revoke_epoch: source.revoke_epoch.saturating_add(1),
            })
            .collect::<Vec<_>>();
        revoked.compact_sort_by(|left, right| {
            (&left.host_id, &left.device_id, &left.source_id).cmp(&(
                &right.host_id,
                &right.device_id,
                &right.source_id,
            ))
        });
        revoked
    }

    pub(super) fn plan_revoke_all_current_visual_sources(
        &self,
        unavailable_capabilities: &[PerceptionCapabilitySnapshot],
    ) -> Result<Vec<VisualSourceRevocation>> {
        if unavailable_capabilities.len() != self.tool_registry.len() {
            return Err(invalid(
                "global visual revoke must cover every registered sensor",
            ));
        }
        let mut seen = HashSet::new();
        for capability in unavailable_capabilities {
            capability.validate_contract()?;
            if capability.state == PerceptionCapabilityState::Available
                || !seen.insert((
                    capability.host_id.clone(),
                    capability.device_id.clone(),
                    capability.sensor_id.clone(),
                ))
            {
                return Err(invalid(
                    "global visual revoke contains available or duplicate sensor",
                ));
            }
            let old = self
                .tool_registry
                .iter()
                .map(|snapshot| &snapshot.capability)
                .find(|old| {
                    old.host_id == capability.host_id
                        && old.device_id == capability.device_id
                        && old.sensor_id == capability.sensor_id
                })
                .ok_or_else(|| invalid("global visual revoke contains an unregistered sensor"))?;
            if capability.tool_registry_revision <= old.tool_registry_revision
                || capability.authorization_generation < old.authorization_generation
            {
                return Err(invalid(
                    "global visual revoke revision or authorization regressed",
                ));
            }
        }
        Ok(self.plan_clear_session())
    }

    pub(super) fn apply_revoke_all_current_visual_sources(
        &mut self,
        unavailable_capabilities: Vec<PerceptionCapabilitySnapshot>,
    ) -> Vec<VisualSourceRevocation> {
        for capability in unavailable_capabilities {
            if let Some(snapshot) = self.tool_registry.iter_mut().find(|snapshot| {
                snapshot.capability.host_id == capability.host_id
                    && snapshot.capability.device_id == capability.device_id
                    && snapshot.capability.sensor_id == capability.sensor_id
            }) {
                snapshot.capability = capability;
                snapshot.user_consent_attested = false;
            }
        }
        self.clear_session()
    }

    pub(super) fn collect_dedup_auth_checks<'a>(
        &self,
        items: impl Iterator<Item = (&'a str, &'a PerceptionSourceKey)>,
        missing_error: &'static str,
    ) -> Result<Vec<VisualSourceAuthCheck>> {
        let mut seen = BTreeSet::new();
        let mut checks = Vec::new();
        for (input_id, source_key) in items {
            let entry = self
                .active
                .iter()
                .find(|entry| entry.input_id == input_id && entry.source_key == *source_key)
                .ok_or_else(|| invalid(missing_error))?;
            if seen.insert((input_id.to_owned(), source_key.clone())) {
                checks.push(VisualSourceAuthCheck {
                    scope: entry.scope.clone(),
                    source_key: entry.source_key.clone(),
                    source_kind: entry.source_kind,
                    revoke_epoch: entry.revoke_epoch,
                    authorization_generation: entry.authorization_generation,
                    retention: entry.retention,
                });
            }
        }
        Ok(checks)
    }
}

impl MemoryRuntime {
    pub(super) fn perception_state_raw(&self) -> Result<MutexGuard<'_, RuntimePerceptionState>> {
        self.perception.lock_state()
    }

    pub(super) fn perception_state_with_budget(
        &self,
    ) -> Result<MutexGuard<'_, RuntimePerceptionState>> {
        let budget = self.visual_perception_budget();
        let mut guard = self.perception.lock_state()?;
        guard.budget = budget;
        Ok(guard)
    }
}
