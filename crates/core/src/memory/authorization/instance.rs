//! Canonical execution addresses. The first allocation owns its name permanently.
//! Reallocations are disjoint even if the caller reuses every business identifier.
//! The issuer prefix is reserved at the registry boundary, not inferred from rows.
use super::SubjectRef;
use crate::compact_runtime::digest::encode_hex_32;
use crate::memory::{SubjectRegistry, SubjectRelationshipGraph, SubjectScopedRuntime};
use sha2::{Digest, Sha256};

const RESERVED: &str = "bm.instance.";

// The short tag can only *deny*. Positive access always requires the full,
// space-qualified instance digest. The fixed-width incarnation permits checking
// historical audience members without scanning all retired generations.
fn denial_tag(id: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"bm/subject-denial/1");
    hash.update(id.as_bytes());
    let mut encoded = encode_hex_32(&hash.finalize().into());
    encoded.truncate(32);
    encoded
}

pub(super) fn excluded_by(ids: &[String], owner: &str) -> bool {
    if ids.binary_search_by(|id| id.as_str().cmp(owner)).is_ok() {
        return true;
    }
    let Some(component) = owner.strip_prefix(RESERVED) else {
        return false;
    };
    let Some((tag, _)) = component.split_once('.') else {
        return true;
    };
    ids.iter().any(|id| denial_tag(id) == tag)
}

impl SubjectRef {
    pub(super) fn audience_subject(&self) -> std::borrow::Cow<'_, str> {
        if self.incarnation > 1 && !self.subject_id.starts_with(RESERVED) {
            self.owner_component().into()
        } else {
            self.subject_id.as_str().into()
        }
    }

    pub(super) fn into_owner(mut self) -> Self {
        if let std::borrow::Cow::Owned(bound) = self.audience_subject() {
            self.subject_id = bound;
        }
        self
    }

    /// The caller must still qualify this component by memory space.
    pub fn owner_component(&self) -> String {
        if self.incarnation == 1 {
            self.subject_id.clone()
        } else {
            format!(
                "{RESERVED}{}.{:016x}.{}",
                denial_tag(&self.subject_id),
                self.incarnation,
                self.storage_subject_id()
            )
        }
    }
}

impl SubjectRegistry {
    /// Freeze exact, already validated endpoints at retirement. This is an
    /// upper bound on later permissions; the host still checks current grants.
    pub fn retire_with_relationships(
        &mut self,
        target: &SubjectRef,
        graph: &SubjectRelationshipGraph,
    ) -> crate::Result<()> {
        if self.active_ref(&target.subject_id)? != *target
            || !graph.validate_against_registry(self).accepted
        {
            return Err(crate::Error::config_code(
                "subject_registry",
                "invalid_retirement_authority",
            ));
        }
        let mut row = self
            .subject(&target.subject_id)
            .ok_or_else(|| crate::Error::config_code("subject_registry", "missing_subject"))?
            .clone();
        let relationships = graph
            .edges
            .iter()
            .filter(|e| {
                e.from_subject_id == target.subject_id || e.to_subject_id == target.subject_id
            })
            .cloned()
            .collect();
        row.lifecycle_state = crate::memory::SubjectLifecycleState::Retired;
        self.upsert_subject(row)
            .map_err(|e| crate::Error::config("subject_registry", e))?;
        let binding = self
            .retired
            .get_mut(&target.subject_id)
            .and_then(|entries| entries.last_mut())
            .ok_or_else(|| crate::Error::config_code("subject_registry", "missing_retirement"))?;
        binding.relationships = relationships;
        Ok(())
    }

    pub fn retired_relationships(
        &self,
        target: &SubjectRef,
    ) -> crate::Result<&[crate::memory::SubjectRelationshipEdge]> {
        self.retired_soul_id(target)?;
        Ok(&self.retired[&target.subject_id][(target.incarnation - 1) as usize].relationships)
    }

    pub(super) fn valid_retirement_endpoints(&self) -> bool {
        self.retired.iter().all(|(id, rows)| {
            rows.iter().enumerate().all(|(idx, entry)| {
                entry.relationships.iter().all(|edge| {
                    let generation = idx as u64 + 1;
                    !edge.edge_id.trim().is_empty()
                        && ((edge.from_subject_id == *id && edge.from_incarnation == generation)
                            || (edge.to_subject_id == *id && edge.to_incarnation == generation))
                        && [
                            (edge.from_subject_id.as_str(), edge.from_incarnation),
                            (edge.to_subject_id.as_str(), edge.to_incarnation),
                        ]
                        .iter()
                        .all(|(subject, n)| {
                            *n > 0
                                && self
                                    .subject(subject)
                                    .is_some_and(|row| row.incarnation >= *n)
                        })
                })
            })
        })
    }

    pub fn instance_by_owner_component(
        &self,
        owner: &str,
        incarnation: u64,
    ) -> crate::Result<SubjectRef> {
        for row in self
            .subjects
            .iter()
            .filter(|s| s.incarnation >= incarnation && incarnation > 0)
        {
            let reference = SubjectRef {
                space_id: self.memory_space_id.clone(),
                subject_id: row.subject_id.clone(),
                incarnation,
            };
            if reference.owner_component() == owner {
                return Ok(reference);
            }
        }
        Err(crate::Error::config_code(
            "subject_registry",
            "instance_not_registered",
        ))
    }
    /// Validate a persisted allow-list entry, including an older registration.
    /// Historical membership does not authorize a new write or a new caller.
    pub fn recognizes_subject_owner(&self, owner: &str) -> bool {
        let Some(component) = owner.strip_prefix(RESERVED) else {
            return self.subject(owner).is_some();
        };
        let Some((_, tail)) = component.split_once('.') else {
            return false;
        };
        let Some((generation, _)) = tail.split_once('.') else {
            return false;
        };
        let Ok(n) = u64::from_str_radix(generation, 16) else {
            return false;
        };
        n > 1 && self.instance_by_owner_component(owner, n).is_ok()
    }

    pub(super) fn has_reserved_addresses(&self) -> bool {
        self.subjects
            .iter()
            .any(|s| s.subject_id.starts_with(RESERVED))
    }

    /// Compile the registered topology for use by owner-keyed planes. Never
    /// persist this projection as authority. The original root is the CAS fence.
    pub fn bind_storage_owners(
        &mut self,
        runtime: &mut SubjectScopedRuntime,
        graph: &mut SubjectRelationshipGraph,
    ) -> crate::Result<()> {
        if self.has_reserved_addresses() {
            return Err(crate::Error::config_code(
                "subject_registry",
                "reserved_instance_address",
            ));
        }
        for row in self.subjects.iter_mut().filter(|row| row.incarnation > 1) {
            let id = SubjectRef::new(&self.memory_space_id, &row.subject_id, row.incarnation)
                .map_err(|_| crate::Error::config_code("subject_registry", "invalid_instance"))?;
            let address = id.owner_component();
            let bind = |name: &mut String| {
                if name == &id.subject_id {
                    name.clone_from(&address);
                }
            };
            bind(&mut runtime.mounted_subject_id);
            bind(&mut runtime.actor_subject_id);
            for edge in &mut graph.edges {
                bind(&mut edge.from_subject_id);
                bind(&mut edge.to_subject_id);
            }
            if let Some(binding) = &mut row.soul_binding {
                bind(&mut binding.owner_subject_id);
            }
            if let Some(history) = self.retired.remove(&id.subject_id) {
                self.retired.insert(address.clone(), history);
            }
            row.subject_id = address;
        }
        Ok(())
    }
}
