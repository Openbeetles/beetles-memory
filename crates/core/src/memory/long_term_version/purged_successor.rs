//! Single-source cryptographic proof for a lawfully purged cross-owner `Supersede` successor.
use super::*;
use crate::memory::{LongTermMemoryTombstone, LongTermTombstoneScope};
const PURGED_SUCCESSOR_STAGE: &str = "long_term_purged_cross_owner_successor";
fn fail(msg: &'static str) -> Error {
    Error::config(PURGED_SUCCESSOR_STAGE, msg)
}
/// Unforgeable proof linking `Supersede(A -> B)` across `B`'s full `(B, 1)..(B, k)` chain to `Tombstone(B)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPurgedCrossOwnerSuccessor {
    memory_space_id: String,
    factual_owner_id: MemorySpaceId,
    predecessor: GovernedOwnerRevisionRef,
    successor: GovernedOwnerRevisionRef,
    superseded_at: u64,
    successor_material_digest: String,
    privacy_class: MemoryPrivacyClass,
    crossed_privacy_boundary: bool,
    has_perception_sources: bool,
    subject_visibility: MemorySubjectVisibilityPolicy,
    source_scope: LongTermTombstoneScope,
    tombstone_record_id: String,
    tombstone_created_at: u64,
    tombstone_operation: LongTermControlOperation,
}

impl VerifiedPurgedCrossOwnerSuccessor {
    pub fn verify(
        revision: &LongTermMemoryControlRevision,
        predecessor_material: &LongTermMemoryVersionMaterial,
        tombstone: &LongTermMemoryTombstone,
        owner_control_revisions: &[LongTermMemoryControlRevision],
    ) -> Result<Self> {
        if !predecessor_material.validate_contract().accepted {
            return Err(fail("predecessor material contract is invalid"));
        }
        revision.validate_contract()?;
        if revision.operation != LongTermControlOperation::Supersede
            || revision.transition.termination != GovernedOwnerTermination::Superseded
            || revision.transition.predecessor != predecessor_material.owner_revision_ref()
            || revision.predecessor_material_digest != predecessor_material.content_digest
            || revision.memory_space_id != predecessor_material.memory_space_id
            || revision.factual_owner_id != predecessor_material.factual_owner_id
            || revision.transition.terminated_at <= predecessor_material.origin.valid_from
        {
            return Err(fail(
                "supersede control revision differs from predecessor material",
            ));
        }

        let Some(successor) = revision.transition.successor.as_ref() else {
            return Err(fail(
                "supersede transition is missing its cross-owner successor",
            ));
        };
        let Some(expected_digest) = revision.successor_material_digest.as_deref() else {
            return Err(fail(
                "supersede control revision is missing its successor material digest",
            ));
        };
        if !successor.is_valid()
            || successor.owner_ref.owner_plane != GovernedMemoryOwnerPlane::LongTerm
            || successor.owner_ref == predecessor_material.owner_ref
            || successor.owner_revision != 1
            || !is_lowercase_sha256(expected_digest)
        {
            return Err(fail("supersede successor reference or digest is invalid"));
        }

        tombstone.validate_contract()?;
        if tombstone.memory_space_id != revision.memory_space_id
            || tombstone.factual_owner_id != revision.factual_owner_id
            || tombstone.record_id != successor.owner_ref.owner_id
            || !matches!(
                tombstone.operation,
                LongTermControlOperation::Delete | LongTermControlOperation::ForgetByQuery
            )
            || tombstone.created_at <= revision.transition.terminated_at
        {
            return Err(fail(
                "purged successor tombstone scope, operation, or timestamp is invalid",
            ));
        }

        let expected_len = usize::try_from(tombstone.last_owner_revision)
            .map_err(|_| fail("tombstone owner revision exceeds platform bounds"))?;
        if expected_len == 0
            || tombstone.purged_control_revision_ids.len() != expected_len
            || owner_control_revisions.len() != expected_len
        {
            return Err(fail(
                "purged successor control revision chain length differs from tombstone",
            ));
        }

        let mut expected_step_digest = expected_digest;
        let mut prev_terminated_at = revision.transition.terminated_at;
        let mut crossed_privacy_boundary = false;
        for (idx, rev) in owner_control_revisions.iter().enumerate() {
            rev.validate_contract()?;
            if rev.operation == LongTermControlOperation::ChangePrivacy {
                crossed_privacy_boundary = true;
            }
            let expected_rev_id = &tombstone.purged_control_revision_ids[idx];
            let step_revision = (idx + 1) as u64;
            let expected_pred = GovernedOwnerRevisionRef {
                owner_ref: successor.owner_ref.clone(),
                owner_revision: step_revision,
            };
            if &rev.revision_id != expected_rev_id
                || rev.memory_space_id != revision.memory_space_id
                || rev.factual_owner_id != revision.factual_owner_id
                || rev.transition.predecessor != expected_pred
                || rev.predecessor_material_digest != expected_step_digest
                || rev.transition.terminated_at <= prev_terminated_at
            {
                return Err(fail(
                    "purged successor control revision chain identity, digest, or time drift",
                ));
            }
            if idx + 1 < expected_len {
                let expected_termination = match rev.operation {
                    LongTermControlOperation::Correct => GovernedOwnerTermination::Corrected,
                    LongTermControlOperation::Refresh
                    | LongTermControlOperation::MarkStale
                    | LongTermControlOperation::ChangeScope
                    | LongTermControlOperation::ChangePrivacy => GovernedOwnerTermination::Revised,
                    _ => {
                        return Err(fail(
                            "intermediate purged successor revision has forbidden operation",
                        ))
                    }
                };
                let expected_next = GovernedOwnerRevisionRef {
                    owner_ref: successor.owner_ref.clone(),
                    owner_revision: step_revision + 1,
                };
                let Some(next_digest) = rev.successor_material_digest.as_deref() else {
                    return Err(fail(
                        "intermediate purged successor revision is missing successor digest",
                    ));
                };
                if rev.transition.termination != expected_termination
                    || rev.transition.successor.as_ref() != Some(&expected_next)
                    || !is_lowercase_sha256(next_digest)
                {
                    return Err(fail(
                        "intermediate purged successor transition contract is invalid",
                    ));
                }
                expected_step_digest = next_digest;
                prev_terminated_at = rev.transition.terminated_at;
            } else {
                let expected_termination = match tombstone.operation {
                    LongTermControlOperation::Delete => GovernedOwnerTermination::Deleted,
                    LongTermControlOperation::ForgetByQuery => GovernedOwnerTermination::Forgotten,
                    _ => unreachable!("validated Delete or ForgetByQuery tombstone operation"),
                };
                if rev.operation != tombstone.operation
                    || rev.transition.termination != expected_termination
                    || rev.transition.successor.is_some()
                    || rev.successor_material_digest.is_some()
                    || rev.predecessor_material_digest != tombstone.previous_digest
                    || rev.transition.terminated_at != tombstone.created_at
                {
                    return Err(fail(
                        "terminal purged successor revision differs from tombstone",
                    ));
                }
            }
        }

        Ok(Self {
            memory_space_id: revision.memory_space_id.clone(),
            factual_owner_id: revision.factual_owner_id.clone(),
            predecessor: revision.transition.predecessor.clone(),
            successor: successor.clone(),
            superseded_at: revision.transition.terminated_at,
            successor_material_digest: expected_digest.to_string(),
            privacy_class: tombstone.privacy_class,
            crossed_privacy_boundary,
            has_perception_sources: tombstone.has_perception_sources,
            subject_visibility: tombstone.subject_visibility.clone(),
            source_scope: tombstone.source_scope.clone(),
            tombstone_record_id: tombstone.record_id.clone(),
            tombstone_created_at: tombstone.created_at,
            tombstone_operation: tombstone.operation,
        })
    }

    pub fn memory_space_id(&self) -> &str {
        &self.memory_space_id
    }
    pub fn factual_owner_id(&self) -> &str {
        &self.factual_owner_id
    }
    pub fn predecessor(&self) -> &GovernedOwnerRevisionRef {
        &self.predecessor
    }
    pub fn successor(&self) -> &GovernedOwnerRevisionRef {
        &self.successor
    }
    pub fn superseded_at(&self) -> u64 {
        self.superseded_at
    }
    pub fn privacy_class(&self) -> MemoryPrivacyClass {
        self.privacy_class
    }
    pub fn crossed_privacy_boundary(&self) -> bool {
        self.crossed_privacy_boundary
    }
    pub fn has_perception_sources(&self) -> bool {
        self.has_perception_sources
    }
    pub fn subject_visibility(&self) -> &MemorySubjectVisibilityPolicy {
        &self.subject_visibility
    }
    pub fn tombstone_created_at(&self) -> u64 {
        self.tombstone_created_at
    }
    pub fn tombstone_operation(&self) -> LongTermControlOperation {
        self.tombstone_operation
    }

    pub fn permits_chat(&self, chat_id: &str) -> bool {
        self.source_scope
            .permits(&self.memory_space_id, &self.tombstone_record_id, chat_id)
    }
    pub fn matches_transition(
        &self,
        transition: &GovernedOwnerTransition,
        predecessor_material: &LongTermMemoryVersionMaterial,
    ) -> bool {
        self.memory_space_id == predecessor_material.memory_space_id
            && self.factual_owner_id == predecessor_material.factual_owner_id
            && self.predecessor == predecessor_material.owner_revision_ref()
            && self.predecessor == transition.predecessor
            && transition.termination == GovernedOwnerTermination::Superseded
            && transition.successor.as_ref() == Some(&self.successor)
            && transition.terminated_at == self.superseded_at
    }
    pub fn matches_control_revision(
        &self,
        revision: &LongTermMemoryControlRevision,
        predecessor_material: &LongTermMemoryVersionMaterial,
    ) -> bool {
        revision.operation == LongTermControlOperation::Supersede
            && revision.memory_space_id == self.memory_space_id
            && revision.factual_owner_id == self.factual_owner_id
            && revision.predecessor_material_digest == predecessor_material.content_digest
            && revision.successor_material_digest.as_deref()
                == Some(self.successor_material_digest.as_str())
            && self.matches_transition(&revision.transition, predecessor_material)
    }
}
