//! Scoped read-only adapters for `LongTermMemoryReadStore` and
//! `LongTermMemoryControlReadStore` over single point-in-time `MemoryStorage` snapshots.

use std::collections::BTreeSet;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    filter_and_rank_long_term_entries, long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, scoped_long_term_control_storage_key, ControlEffectRef,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, LongTermMemoryControlAuditEvent,
    LongTermMemoryControlReadStore, LongTermMemoryControlRevision, LongTermMemoryEntry,
    LongTermMemoryHeadManifest, LongTermMemoryReadStore, LongTermMemoryTombstone,
    LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, MemoryLongTermGovernancePolicy,
    LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, ControlPlaneScopeManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;

use super::{current_unix_secs, ScopedStoragePlatform};

const LONG_TERM_GOVERNANCE_POLICY_REQUIRED_FIELDS: &[&str] = &[
    "schema_version",
    "policy_revision",
    "memory_space_id",
    "policy_id",
    "kind",
    "selector",
    "reason",
    "created_at",
    "updated_at",
];
const LONG_TERM_GOVERNANCE_POLICY_OPTIONAL_FIELDS: &[&str] = &["duration", "expires_at"];
const LONG_TERM_CONTROL_AUDIT_REQUIRED_FIELDS: &[&str] = &[
    "schema_version",
    "event_id",
    "transaction_id",
    "operation",
    "effects",
    "reason",
    "factual_owner_id",
    "created_at",
];
const LONG_TERM_CONTROL_AUDIT_OPTIONAL_FIELDS: &[&str] = &["actor_subject_id", "memory_space_id"];

fn require_object_fields(
    value: &Value,
    required: &[&str],
    optional: &[&str],
    stage: &'static str,
) -> Result<()> {
    let object = value
        .as_object()
        .ok_or_else(|| Error::config(stage, "typed document must be a JSON object"))?;
    let required_set: BTreeSet<&str> = required.iter().copied().collect();
    let allowed_set: BTreeSet<&str> = required
        .iter()
        .copied()
        .chain(optional.iter().copied())
        .collect();
    let actual_set: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    if !required_set.is_subset(&actual_set) || !actual_set.is_subset(&allowed_set) {
        return Err(Error::config(
            stage,
            format!(
                "typed document fields differ from exact schema; required={required_set:?}; actual={actual_set:?}"
            ),
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct ScopedLongTermMemoryStore {
    platform: ScopedStoragePlatform,
    memory_space_id: String,
    factual_owner_id: String,
}

impl ScopedLongTermMemoryStore {
    pub(crate) fn new(
        platform: ScopedStoragePlatform,
        memory_space_id: impl Into<String>,
        factual_owner_id: impl Into<String>,
    ) -> Self {
        Self {
            platform,
            memory_space_id: memory_space_id.into(),
            factual_owner_id: factual_owner_id.into(),
        }
    }

    fn decode_head_in_snapshot(
        snap: &dyn StorageSnapshot,
        key: &str,
    ) -> Result<Option<LongTermMemoryHeadManifest>> {
        let Some(raw) = snap.get_json(LONG_TERM_HEAD_MANIFEST_NAMESPACE, key)? else {
            return Ok(None);
        };
        bm_core::compact_runtime::json::from_value(raw)
            .map(Some)
            .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))
    }

    fn current_projection_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
        head: &LongTermMemoryHeadManifest,
    ) -> Result<LongTermMemoryEntry> {
        let material_key = long_term_version_material_key(
            &self.memory_space_id,
            &self.factual_owner_id,
            &head.owner_ref,
            head.current_revision,
        )?;
        let raw = snap
            .get_json(LONG_TERM_VERSION_MATERIAL_NAMESPACE, &material_key)?
            .ok_or_else(|| {
                Error::config(
                    "long_term_storage_scope",
                    "head current material is missing",
                )
            })?;
        let material: LongTermMemoryVersionMaterial =
            bm_core::compact_runtime::json::from_value(raw)
                .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
        let expected_digest = head
            .retained_revision_digests
            .iter()
            .find(|entry| entry.owner_revision == head.current_revision)
            .map(|entry| entry.content_digest.as_str());
        if material.memory_space_id != head.memory_space_id
            || material.factual_owner_id != head.factual_owner_id
            || material.owner_ref != head.owner_ref
            || material.owner_revision != head.current_revision
            || expected_digest != Some(material.content_digest.as_str())
        {
            return Err(Error::config(
                "long_term_storage_scope",
                "head current material identity or digest drift",
            ));
        }
        material.to_current_projection()
    }
}

impl LongTermMemoryReadStore for ScopedLongTermMemoryStore {
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let entries = LongTermMemoryReadStore::list(self, usize::MAX)?;
        Ok(filter_and_rank_long_term_entries(
            entries,
            query,
            source_chat_id,
            current_unix_secs(),
            (limit > 0).then_some(limit),
        ))
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id.to_string());
        let key =
            long_term_version_head_key(&self.memory_space_id, &self.factual_owner_id, &owner_ref)?;
        self.platform.storage().with_snapshot(|snap| {
            let Some(head) = Self::decode_head_in_snapshot(snap, &key)? else {
                return Ok(None);
            };
            if head.owner_ref != owner_ref
                || head.memory_space_id != self.memory_space_id
                || head.factual_owner_id != self.factual_owner_id
                || !head.validate_contract().accepted
            {
                return Err(Error::config(
                    "long_term_storage_scope",
                    "long-term head identity or contract drift",
                ));
            }
            if head.terminal_transition_ref.is_some() {
                return Ok(None);
            }
            self.current_projection_in_snapshot(snap, &head).map(Some)
        })
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let manifest_key =
            long_term_version_scope_manifest_key(&self.memory_space_id, &self.factual_owner_id)?;
        self.platform.storage().with_snapshot(|snap| {
            let Some(raw) =
                snap.get_json(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, &manifest_key)?
            else {
                return Ok(Vec::new());
            };
            let manifest: LongTermMemoryVersionScopeManifest =
                bm_core::compact_runtime::json::from_value(raw)
                    .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
            let expected_manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
                &self.memory_space_id,
                &self.factual_owner_id,
                manifest.manifest_revision,
                manifest.head_bindings.clone(),
                manifest.transition_bindings.clone(),
            )?;
            if manifest != expected_manifest || manifest.physical_key != manifest_key {
                return Err(Error::config(
                    "long_term_storage_scope",
                    "long-term scope manifest closure or scope drift",
                ));
            }
            let mut entries = Vec::new();
            for binding in &manifest.head_bindings {
                let head = Self::decode_head_in_snapshot(snap, &binding.head_physical_key)?
                    .ok_or_else(|| {
                        Error::config("long_term_storage_scope", "scope head is missing")
                    })?;
                if !head.validate_contract().accepted
                    || head.memory_space_id != self.memory_space_id
                    || head.factual_owner_id != self.factual_owner_id
                    || LongTermMemoryVersionHeadBinding::from_head(&head)? != *binding
                {
                    return Err(Error::config(
                        "long_term_storage_scope",
                        "scope head binding drift",
                    ));
                }
                if head.terminal_transition_ref.is_some() {
                    continue;
                }
                entries.push(self.current_projection_in_snapshot(snap, &head)?);
            }
            entries.compact_sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
            if limit > 0 {
                entries.truncate(limit);
            }
            Ok(entries)
        })
    }

    fn count(&self) -> Result<usize> {
        Ok(LongTermMemoryReadStore::list(self, usize::MAX)?.len())
    }
}

pub(crate) trait ScopedControlReadDoc: Sized {
    const EXPECTED_NAMESPACE: &'static str;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self>;
}

fn ensure_scoped_control_key(
    namespace: &str,
    physical_key: &str,
    memory_space_id: &str,
    logical_key: &str,
) -> Result<()> {
    let expected = scoped_long_term_control_storage_key(memory_space_id, namespace, logical_key)?;
    if expected != physical_key {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane document physical key is not canonical",
        ));
    }
    Ok(())
}

impl ScopedControlReadDoc for LongTermMemoryControlRevision {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_CONTROL_REVISION_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        let revision: Self = bm_core::compact_runtime::json::from_value(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control revision decode failed: {e}"),
            )
        })?;
        if revision.memory_space_id != memory_space_id
            || revision.factual_owner_id != factual_owner_id
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control revision owner scope differs from the manifest scope",
            ));
        }
        ensure_scoped_control_key(
            namespace,
            physical_key,
            memory_space_id,
            &revision.revision_id,
        )?;
        Ok(revision)
    }
}

impl ScopedControlReadDoc for LongTermMemoryTombstone {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        let tombstone: Self = bm_core::compact_runtime::json::from_value(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control tombstone decode failed: {e}"),
            )
        })?;
        tombstone.validate_contract().map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control tombstone contract failed: {e}"),
            )
        })?;
        if tombstone.memory_space_id != memory_space_id
            || tombstone.factual_owner_id != factual_owner_id
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control tombstone owner scope differs from the manifest scope",
            ));
        }
        ensure_scoped_control_key(
            namespace,
            physical_key,
            memory_space_id,
            &tombstone.record_id,
        )?;
        Ok(tombstone)
    }
}

impl ScopedControlReadDoc for MemoryLongTermGovernancePolicy {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_GOVERNANCE_POLICY_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: Value,
        memory_space_id: &str,
        _factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        require_object_fields(
            &value,
            LONG_TERM_GOVERNANCE_POLICY_REQUIRED_FIELDS,
            LONG_TERM_GOVERNANCE_POLICY_OPTIONAL_FIELDS,
            "control_plane_scope_manifest",
        )?;
        let policy: Self = bm_core::compact_runtime::json::from_value(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("governance policy decode failed: {e}"),
            )
        })?;
        if policy.memory_space_id != memory_space_id
            || policy.selector.memory_space_id.as_deref() != Some(memory_space_id)
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "governance policy must declare the exact memory-space closure",
            ));
        }
        ensure_scoped_control_key(namespace, physical_key, memory_space_id, &policy.policy_id)?;
        Ok(policy)
    }
}

impl ScopedControlReadDoc for LongTermMemoryControlAuditEvent {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_CONTROL_AUDIT_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        require_object_fields(
            &value,
            LONG_TERM_CONTROL_AUDIT_REQUIRED_FIELDS,
            LONG_TERM_CONTROL_AUDIT_OPTIONAL_FIELDS,
            "control_plane_scope_manifest",
        )?;
        let audit: Self = bm_core::compact_runtime::json::from_value(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control audit decode failed: {e}"),
            )
        })?;
        if audit.memory_space_id.as_deref() != Some(memory_space_id)
            || audit.factual_owner_id != factual_owner_id
            || audit.effects.iter().any(|effect| match effect {
                ControlEffectRef::Revision {
                    factual_owner_id: effect_owner_id,
                    ..
                }
                | ControlEffectRef::Tombstone {
                    factual_owner_id: effect_owner_id,
                    ..
                }
                | ControlEffectRef::Policy {
                    factual_owner_id: effect_owner_id,
                    ..
                } => effect_owner_id != factual_owner_id,
            })
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control audit owner closure differs from the manifest scope",
            ));
        }
        ensure_scoped_control_key(namespace, physical_key, memory_space_id, &audit.event_id)?;
        Ok(audit)
    }
}

#[derive(Clone)]
pub(crate) struct ScopedLongTermMemoryControlReadStore {
    platform: ScopedStoragePlatform,
    memory_space_id: String,
    control_owner_id: String,
}

impl ScopedLongTermMemoryControlReadStore {
    pub(crate) fn new(
        platform: ScopedStoragePlatform,
        memory_space_id: impl Into<String>,
        control_owner_id: impl Into<String>,
    ) -> Self {
        Self {
            platform,
            memory_space_id: memory_space_id.into(),
            control_owner_id: control_owner_id.into(),
        }
    }

    fn list_scoped<T: ScopedControlReadDoc>(&self, namespace: &str) -> Result<Vec<T>> {
        const STAGE: &str = "control_plane_scope_manifest";
        let manifest_key =
            control_plane_scope_manifest_key(&self.memory_space_id, &self.control_owner_id)?;
        let max_entries = self.platform.capacity().kv_max_entries;
        self.platform.storage().with_snapshot(|snap| {
            let Some(manifest_val) =
                snap.get_json(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, &manifest_key)?
            else {
                return Ok(Vec::new());
            };
            let manifest: ControlPlaneScopeManifest =
                bm_core::compact_runtime::json::from_value(manifest_val).map_err(|e| {
                    Error::config(STAGE, format!("control read manifest decode failed: {e}"))
                })?;
            manifest.validate(max_entries)?;
            if manifest.physical_key != manifest_key
                || manifest.memory_space_id != self.memory_space_id
                || manifest.mounted_subject_id != self.control_owner_id
            {
                return Err(Error::config(
                    STAGE,
                    "control read manifest differs from the exact mounted subject scope",
                ));
            }
            let entries: Vec<_> = manifest
                .entries
                .iter()
                .filter(|entry| entry.namespace == namespace)
                .collect();
            let keys: Vec<String> = entries.iter().map(|e| e.key.clone()).collect();
            let mut loaded = snap.get_json_batch(namespace, &keys)?;
            entries
                .into_iter()
                .map(|entry| {
                    let value = loaded.remove(&entry.key).ok_or_else(|| {
                        Error::config(STAGE, "manifested control document is missing")
                    })?;
                    entry.validate_value(&value)?;
                    T::decode_for_scope(
                        namespace,
                        &entry.key,
                        value,
                        &self.memory_space_id,
                        &self.control_owner_id,
                    )
                })
                .collect()
        })
    }
}

impl LongTermMemoryControlReadStore for ScopedLongTermMemoryControlReadStore {
    fn list_long_term_control_revisions(
        &self,
        record_id: &str,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlRevision>> {
        let mut revisions = self
            .list_scoped::<LongTermMemoryControlRevision>(LONG_TERM_CONTROL_REVISION_NAMESPACE)?;
        revisions
            .retain(|revision| revision.transition.predecessor.owner_ref.owner_id == record_id);
        revisions.compact_sort_by_key(|revision| std::cmp::Reverse(revision.created_at));
        revisions.truncate(limit);
        Ok(revisions)
    }

    fn get_long_term_control_tombstone(
        &self,
        record_id: &str,
    ) -> Result<Option<LongTermMemoryTombstone>> {
        Ok(self
            .list_scoped::<LongTermMemoryTombstone>(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?
            .into_iter()
            .find(|tombstone| tombstone.record_id == record_id))
    }

    fn list_long_term_control_tombstones(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryTombstone>> {
        let mut tombstones =
            self.list_scoped::<LongTermMemoryTombstone>(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?;
        tombstones.compact_sort_by_key(|tombstone| std::cmp::Reverse(tombstone.created_at));
        tombstones.truncate(limit);
        Ok(tombstones)
    }

    fn list_long_term_governance_policies(
        &self,
        limit: usize,
    ) -> Result<Vec<MemoryLongTermGovernancePolicy>> {
        let mut policies = self
            .list_scoped::<MemoryLongTermGovernancePolicy>(LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)?;
        policies.compact_sort_by_key(|policy| std::cmp::Reverse(policy.updated_at));
        policies.truncate(limit);
        Ok(policies)
    }

    fn list_long_term_control_audit(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlAuditEvent>> {
        let mut events =
            self.list_scoped::<LongTermMemoryControlAuditEvent>(LONG_TERM_CONTROL_AUDIT_NAMESPACE)?;
        events.compact_sort_by_key(|event| std::cmp::Reverse(event.created_at));
        events.truncate(limit);
        Ok(events)
    }
}
