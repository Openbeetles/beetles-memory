//! One persisted registry per space. The Store owns initialization and atomic stamp comparison.
//! The digest commits to the snapshot. It is neither a credential nor an offline rollback anchor.
use super::{canonical, require, Decision, DenyReason, ReadStamp, SubjectRef};
use crate::compact_runtime::{digest::digest_json_parts_hex, CompactBTreeExt};
use crate::memory::{SubjectLifecycleState, SubjectRegistry};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectAuthorityRoot {
    pub registry: SubjectRegistry,
    pub revision: u64,
    pub store_incarnation: u64,
    pub digest: String,
}

impl SubjectAuthorityRoot {
    /// A trusted bootstrap transaction on an empty target is the only caller for revision one.
    pub fn new(registry: SubjectRegistry, store_incarnation: u64) -> Decision<Self> {
        Self::seal(registry, store_incarnation, 1)
    }

    /// A local restore takes the current live registry and revision, never
    /// grants from an archive. The new store cannot reuse old credentials.
    pub fn for_new_store(&self, store_incarnation: u64) -> Decision<Self> {
        self.validate()?;
        require(
            self.store_incarnation != store_incarnation,
            DenyReason::InvalidTransition,
        )?;
        Self::seal(self.registry.clone(), store_incarnation, self.revision)
    }

    fn seal(registry: SubjectRegistry, store_incarnation: u64, revision: u64) -> Decision<Self> {
        let mut root = Self {
            registry,
            store_incarnation,
            revision,
            digest: String::new(),
        };
        root.digest = root.validated_digest()?;
        Ok(root)
    }

    fn validated_digest(&self) -> Decision<String> {
        require(
            self.revision > 0
                && self.store_incarnation > 0
                && canonical(&self.registry.memory_space_id)
                && !self.registry.has_reserved_addresses()
                && self.registry.valid_retirement_endpoints()
                && self.registry.validate_contract().accepted,
            DenyReason::InvalidContract,
        )?;
        for row in &self.registry.subjects {
            require(
                row.incarnation <= self.revision,
                DenyReason::InvalidTransition,
            )?;
            if self.revision == 1 {
                require(
                    row.lifecycle_state != SubjectLifecycleState::Retired,
                    DenyReason::InvalidTransition,
                )?;
            }
            if row.incarnation > 1 {
                if let Some(soul) = &row.soul_binding {
                    let identity = SubjectRef::new(
                        &self.registry.memory_space_id,
                        &row.subject_id,
                        row.incarnation,
                    )?;
                    require(
                        soul.soul_id == identity.recreated_soul_id()?,
                        DenyReason::InvalidIdentity,
                    )?;
                }
            }
        }
        // Registry order is significant for default-agent and primary-user selection.
        digest_json_parts_hex(&[
            &"bm/subject-authority-root/1",
            &self.store_incarnation,
            &self.revision,
            &self.registry,
        ])
        .map_err(|_| DenyReason::InvalidContract)
    }

    pub fn validate(&self) -> Decision<()> {
        require(
            self.validated_digest()? == self.digest,
            DenyReason::InvalidContract,
        )
    }

    pub fn validate_initial(&self) -> Decision<()> {
        require(self.revision == 1, DenyReason::InvalidTransition)?;
        self.validate()
    }

    /// Project a root already admitted at the persistence boundary.
    pub fn read_stamp(&self) -> ReadStamp {
        ReadStamp {
            store_incarnation: self.store_incarnation,
            space_id: self.registry.memory_space_id.clone(),
            authority_revision: self.revision,
            authority_digest: self.digest.clone(),
        }
    }

    /// No-op retries reuse the existing receipt and must not mint a new revision.
    pub fn next(&self, registry: SubjectRegistry) -> Decision<Self> {
        self.validate()?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(DenyReason::InvalidTransition)?;
        let next = Self::seal(registry, self.store_incarnation, revision)?;
        self.check_registry_transition(&next.registry)?;
        Ok(next)
    }

    /// Validate both images of a submitted update. The Store must separately compare the
    /// expected ReadStamp to the current row within the committing transaction.
    pub fn validate_successor(&self, next: &Self) -> Decision<()> {
        self.validate()?;
        require(
            self.store_incarnation == next.store_incarnation
                && self.revision.checked_add(1) == Some(next.revision),
            DenyReason::InvalidTransition,
        )?;
        next.validate()?;
        self.check_registry_transition(&next.registry)
    }

    fn check_registry_transition(&self, next: &SubjectRegistry) -> Decision<()> {
        use SubjectLifecycleState::{Active, Retired};
        require(
            self.registry.memory_space_id == next.memory_space_id
                && self.registry != *next
                && next.preserves_retirements(&self.registry),
            DenyReason::InvalidTransition,
        )?;
        // validate_contract binds every watermark to a unique row and its precise lifecycle.
        // Keeping every previous row and checking its generation therefore preserves all floors.
        let mut previous = self
            .registry
            .subjects
            .iter()
            .map(|row| (row.subject_id.as_str(), row))
            .collect_btree_map();
        for row in &next.subjects {
            let Some(old) = previous.remove(row.subject_id.as_str()) else {
                require(
                    row.incarnation == 1 && row.lifecycle_state != Retired,
                    DenyReason::InvalidTransition,
                )?;
                continue;
            };
            if old == row {
                continue;
            }
            if old.lifecycle_state != Retired && row.lifecycle_state == Retired {
                let target =
                    SubjectRef::new(&next.memory_space_id, &row.subject_id, row.incarnation)?;
                let relationships = next
                    .retired_relationships(&target)
                    .map_err(|_| DenyReason::InvalidIdentity)?;
                for edge in relationships {
                    for (id, n) in [
                        (&edge.from_subject_id, edge.from_incarnation),
                        (&edge.to_subject_id, edge.to_incarnation),
                    ] {
                        require(
                            self.registry
                                .active_ref(id)
                                .is_ok_and(|prior| prior.incarnation == n),
                            DenyReason::InvalidTransition,
                        )?;
                    }
                }
            }
            require(old.kind == row.kind, DenyReason::InvalidTransition)?;
            if old.lifecycle_state == Retired {
                require(
                    row.lifecycle_state == Active
                        && old.incarnation.checked_add(1) == Some(row.incarnation)
                        && (old.soul_binding.is_none() || old.soul_binding != row.soul_binding),
                    DenyReason::InvalidTransition,
                )?;
            } else {
                require(
                    old.incarnation == row.incarnation && old.soul_binding == row.soul_binding,
                    DenyReason::InvalidTransition,
                )?;
            }
        }
        require(previous.is_empty(), DenyReason::InvalidTransition)
    }
}

impl SubjectRef {
    pub(in crate::memory) fn recreated_soul_id(&self) -> Decision<String> {
        let digest = digest_json_parts_hex(&[&"bm/subject-soul/1", self])
            .map_err(|_| DenyReason::InvalidContract)?;
        Ok(format!("soul:{digest}"))
    }
}
