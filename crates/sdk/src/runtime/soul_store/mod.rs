//! Clean Subject Soul & Relationship Source domain repository over `crate::storage::MemoryStorage`.
//!
//! Separates pure Subject Soul and Relationship Source business semantics from persistence
//! storage primitives and privilege enforcement.

pub(crate) mod keys;
pub(crate) mod pristine_verify;
pub(crate) mod read;
pub(crate) mod read_snapshot;
pub(crate) mod read_verify;
pub(crate) mod relationship_write;
pub(crate) mod withdrawal;
pub(crate) mod write;
pub(crate) mod write_validate;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extra;

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::memory::{SubjectSoulContractError, SubjectSoulLifecycleErrorKey};
use bm_core::{Error, ErrorClass};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::storage::error::STORE_MEDIUM_CAPACITY_STAGE;
use crate::storage::MemoryStorage;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SubjectSoulStoreFailureStage {
    Contract,
    ExpectedState,
    RepairRequired,
    Capacity,
    Commit,
}

impl SubjectSoulStoreFailureStage {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Contract => "subject_soul_store_contract",
            Self::ExpectedState => "subject_soul_store_expected_state",
            Self::RepairRequired => "subject_soul_store_repair_required",
            Self::Capacity => "subject_soul_store_capacity",
            Self::Commit => "subject_soul_store_commit",
        }
    }
}

#[derive(Debug)]
pub(crate) struct SubjectSoulStoreFailure {
    stage: SubjectSoulStoreFailureStage,
    lifecycle_error_key: SubjectSoulLifecycleErrorKey,
    detail: String,
}

impl std::fmt::Display for SubjectSoulStoreFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.stage.as_str(), self.detail)
    }
}

impl SubjectSoulStoreFailure {
    pub(crate) fn contract(error: SubjectSoulContractError) -> Self {
        Self {
            stage: SubjectSoulStoreFailureStage::Contract,
            lifecycle_error_key: error.key,
            detail: error.reason,
        }
    }

    pub(crate) fn expected_state(
        lifecycle_error_key: SubjectSoulLifecycleErrorKey,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            stage: SubjectSoulStoreFailureStage::ExpectedState,
            lifecycle_error_key,
            detail: detail.into(),
        }
    }

    pub(crate) fn repair(detail: impl Into<String>) -> Self {
        Self {
            stage: SubjectSoulStoreFailureStage::RepairRequired,
            lifecycle_error_key: SubjectSoulLifecycleErrorKey::RepairRequired,
            detail: detail.into(),
        }
    }

    /// Maps `MemoryStorage` errors into exact contract-tested Soul failure stages and keys.
    ///
    /// Distinguishes idempotency intent digest conflicts (`OperationConflict`) from OCC
    /// precondition/generation conflicts (`GenerationConflict`) by error message code rather
    /// than legacy stage substrings.
    pub(crate) fn from_store(error: Error) -> Self {
        let source_stage = error.stage();
        let detail = error.to_string();
        let (stage, lifecycle_error_key) = if error.class() == Some(ErrorClass::Conflict) {
            if detail.contains("idempotency_intent_digest_conflict") {
                (
                    SubjectSoulStoreFailureStage::ExpectedState,
                    SubjectSoulLifecycleErrorKey::OperationConflict,
                )
            } else {
                (
                    SubjectSoulStoreFailureStage::ExpectedState,
                    SubjectSoulLifecycleErrorKey::GenerationConflict,
                )
            }
        } else if source_stage == STORE_MEDIUM_CAPACITY_STAGE
            || source_stage.contains("budget")
            || source_stage.contains("capacity")
        {
            (
                SubjectSoulStoreFailureStage::Capacity,
                SubjectSoulLifecycleErrorKey::CapacityExceeded,
            )
        } else if source_stage.contains("repair") || source_stage.contains("closure") {
            (
                SubjectSoulStoreFailureStage::RepairRequired,
                SubjectSoulLifecycleErrorKey::RepairRequired,
            )
        } else {
            (
                SubjectSoulStoreFailureStage::Commit,
                SubjectSoulLifecycleErrorKey::RepairRequired,
            )
        };
        Self {
            stage,
            lifecycle_error_key,
            detail,
        }
    }

    pub(crate) const fn stage(&self) -> SubjectSoulStoreFailureStage {
        self.stage
    }

    pub(crate) const fn lifecycle_error_key(&self) -> SubjectSoulLifecycleErrorKey {
        self.lifecycle_error_key
    }

    pub(crate) fn into_store_error(self) -> Error {
        if self.stage == SubjectSoulStoreFailureStage::ExpectedState {
            Error::conflict(self.stage.as_str(), self.detail)
        } else {
            Error::config(self.stage.as_str(), self.detail)
        }
    }
}

/// Clean Subject Soul & Relationship Source repository bound to `MemoryStorage`.
#[derive(Clone)]
pub(crate) struct SoulStore {
    storage: MemoryStorage,
}

impl SoulStore {
    pub(crate) fn new(storage: MemoryStorage) -> Self {
        Self { storage }
    }

    pub(crate) fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    /// Verifies in a single snapshot that no head, manifest, layer, material, tombstone,
    /// projection, or operation result exists for `soul_id`.
    pub(crate) fn verify_pristine_absent_soul(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        soul_id: &str,
    ) -> std::result::Result<(), SubjectSoulStoreFailure> {
        let mut out: Option<std::result::Result<(), SubjectSoulStoreFailure>> = None;
        self.storage
            .with_snapshot(|snap| {
                out = Some(pristine_verify::verify_pristine_absent_soul_in_snapshot(
                    snap,
                    memory_space_id,
                    subject_id,
                    soul_id,
                ));
                Ok(())
            })
            .map_err(SubjectSoulStoreFailure::from_store)?;
        out.expect("snapshot closure evaluated pristine soul verification")
    }

    /// Verifies in a single snapshot that no relationship source root, revision, or operation
    /// result exists for `relationship_id`.
    pub(crate) fn verify_pristine_absent_relationship(
        &self,
        memory_space_id: &str,
        relationship_id: &str,
    ) -> std::result::Result<(), SubjectSoulStoreFailure> {
        let mut out: Option<std::result::Result<(), SubjectSoulStoreFailure>> = None;
        self.storage
            .with_snapshot(|snap| {
                out = Some(
                    pristine_verify::verify_pristine_absent_relationship_in_snapshot(
                        snap,
                        memory_space_id,
                        relationship_id,
                    ),
                );
                Ok(())
            })
            .map_err(SubjectSoulStoreFailure::from_store)?;
        out.expect("snapshot closure evaluated pristine relationship verification")
    }
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Lightweight 64-hex state digest computed from snapshot generation and read documents.
pub(crate) fn compute_snapshot_state_digest(
    generation: u64,
    docs: &BTreeMap<(String, String), Value>,
) -> String {
    let mut hasher = Sha256::new();
    keys::hash_field(&mut hasher, b"bm.soul.snapshot_state.v1");
    hasher.update(generation.to_be_bytes());
    for ((ns, key), val) in docs {
        keys::hash_field(&mut hasher, ns.as_bytes());
        keys::hash_field(&mut hasher, key.as_bytes());
        if let Ok(encoded) = bm_core::compact_runtime::json::to_vec(val) {
            keys::hash_field(&mut hasher, &encoded);
        }
    }
    format!("{:x}", hasher.finalize())
}

/// Sealed legacy direct-store rejection helpers (preserving `soul_keyed_stores.rs` contract).
pub(crate) fn sealed_soul_store_write_error(namespace: &'static str) -> Error {
    Error::config_code(namespace, "verified_soul_view_required")
}

pub(crate) fn legacy_relationship_constitution_error() -> Error {
    Error::config(
        "relationship_constitution",
        "legacy relationship_constitution namespace retired; use relationship_source_constitutions",
    )
}

pub(crate) fn legacy_turn_continuity_evidence_error() -> Error {
    Error::config(
        "turn_continuity_evidence",
        "legacy turn_continuity_evidence namespace retired; use soul_turn_persona_evidence",
    )
}
