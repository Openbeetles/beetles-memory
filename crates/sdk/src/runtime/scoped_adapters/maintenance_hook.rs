//! Unified `SdkDomainMaintenanceHook` composing all 6 domain verifiers (`SubjectAuthority`,
//! `Soul`, `Transcript`, `Recall`, `Perception`, `Procedural`) plus derived transcript index
//! repair, wired into `ScopedStoragePlatform::{verify_sqlite, verify_sqlite_offline,
//! repair_sqlite, compact_sqlite}`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Instant;

use bm_core::budget::{GovernedStateRuntimeBudget, RuntimeBudgetReport};
use bm_core::memory::{
    MemoryMutationOperationKind, MemoryMutationReceipt, RelationshipSourceConstitutionV1,
    RelationshipSourceScopeManifestV1, SubjectSoulGenerationTombstoneV1,
    SubjectSoulLifecycleHeadV1, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1,
    SubjectSoulReadViewV1, SubjectSoulRelationshipProjectionV1, SubjectSoulRevisionMaterialV1,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::runtime::perception_store::archive_and_verify::PerceptionDomainVerifier;
use crate::runtime::procedural_store::verify::ProceduralDomainVerifier;
use crate::runtime::recall_store::verify::RecallDomainVerifier;
use crate::runtime::soul_store::keys::{
    relationship_source_operation_result_key, relationship_source_revision_key,
    relationship_source_scope_key, subject_global_soul_namespaces,
    subject_soul_generation_tombstone_key, subject_soul_operation_result_key,
    subject_soul_relationship_projection_key, subject_soul_revision_material_key,
    subject_soul_scope_key, validate_composite_result, RelationshipSourceDurableOperationResultV1,
    SubjectSoulDurableOperationResultV1, RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
    SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::read_snapshot::hydrate_existing_soul;
use crate::runtime::subject_authority_store::verify_subject_authority_in_snapshot;
use crate::runtime::transcript_store::maintenance::TranscriptDomainMaintenanceHook;
use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::config::{open_runtime_budget_authority, StoreBackendConfig, StoreBackendKind};
use crate::storage::error::{
    SqliteCompactionReport, SqliteRepairOutcome, SqliteVerificationFinding,
    SqliteVerificationReport,
};
use crate::storage::types::WriteBatch;
use crate::storage::MemoryStorage;

use super::{current_unix_secs, ScopedStoragePlatform};

/// Unified read-only domain verifier + derived-index repair hook plugged into SQLite
/// verification and repair (both online and offline).
pub(crate) struct SdkDomainMaintenanceHook {
    governed_budget: GovernedStateRuntimeBudget,
}

impl SdkDomainMaintenanceHook {
    pub(crate) fn new(governed_budget: GovernedStateRuntimeBudget) -> Self {
        Self { governed_budget }
    }

    pub(crate) fn from_runtime_budget(budget: &RuntimeBudgetReport) -> Self {
        Self::new(budget.governed_state_budget)
    }

    pub(crate) fn for_config(config: &StoreBackendConfig) -> Result<Self> {
        let now = current_unix_secs().max(1);
        let authority = open_runtime_budget_authority(config, None, now)?;
        let report = authority.current_report(now);
        Ok(Self::from_runtime_budget(&report))
    }
}

fn push_soul_finding(
    findings: &mut Vec<SqliteVerificationFinding>,
    stage: &'static str,
    namespace: &'static str,
) {
    findings.push(SqliteVerificationFinding {
        stage,
        namespace: Some(namespace.to_string()),
        row_id: None,
        derived_index: false,
    });
}

pub(crate) fn verify_subject_soul_domain_in_snapshot(
    snap: &dyn StorageSnapshot,
) -> Result<Vec<SqliteVerificationFinding>> {
    let mut findings = Vec::new();
    let heads: BTreeMap<String, serde_json::Value> = snap
        .list_json_prefix(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, "")?
        .into_iter()
        .collect();
    let manifests: BTreeMap<String, serde_json::Value> = snap
        .list_json_prefix(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, "")?
        .into_iter()
        .collect();
    let gen = snap.generation()?;

    let mut referenced_materials = BTreeSet::new();
    let mut referenced_tombstones = BTreeSet::new();
    let mut referenced_projections = BTreeSet::new();
    let mut referenced_layer_docs = BTreeSet::new();

    let all_keys: BTreeSet<&String> = heads.keys().chain(manifests.keys()).collect();
    for scope_key in all_keys {
        let (Some(head_val), Some(manifest_val)) = (heads.get(scope_key), manifests.get(scope_key))
        else {
            push_soul_finding(
                &mut findings,
                "incomplete_subject_soul_root_pair",
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            );
            continue;
        };
        let Ok(head) =
            bm_core::compact_runtime::json::from_value_ref::<SubjectSoulLifecycleHeadV1>(head_val)
        else {
            push_soul_finding(
                &mut findings,
                "invalid_subject_soul_head",
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            );
            continue;
        };
        let canonical_key =
            subject_soul_scope_key(&head.memory_space_id, &head.subject_id, &head.soul_id);
        if canonical_key.as_deref().ok() != Some(scope_key.as_str()) {
            push_soul_finding(
                &mut findings,
                "noncanonical_subject_soul_root_key",
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            );
            continue;
        }
        let req = SubjectSoulReadRequestV1 {
            target_subject_id: head.subject_id.clone(),
            selector: SubjectSoulReadSelectorV1::Current,
            view: SubjectSoulReadViewV1::OperatorSafe,
        };
        match hydrate_existing_soul(
            snap,
            &head.memory_space_id,
            &head.soul_id,
            &req,
            None,
            scope_key,
            head_val.clone(),
            manifest_val.clone(),
            gen,
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
        ) {
            Ok(verified) => {
                if let Some(h) = &verified.head {
                    referenced_materials.extend(h.retained_revision_refs.iter().cloned());
                    referenced_tombstones.extend(h.retained_tombstone_refs.iter().cloned());
                }
                if let Some(m) = &verified.manifest {
                    for entry in &m.entries {
                        match entry.namespace.as_str() {
                            SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE => {
                                referenced_materials.insert(entry.physical_key.clone());
                            }
                            SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE => {
                                referenced_tombstones.insert(entry.physical_key.clone());
                            }
                            SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE => {
                                referenced_projections.insert(entry.physical_key.clone());
                            }
                            ns if crate::storage::schema::is_subject_global_soul_namespace(ns) => {
                                referenced_layer_docs
                                    .insert((ns.to_string(), entry.physical_key.clone()));
                            }
                            _ => {}
                        }
                    }
                }
            }
            Err(failure) => {
                let err = failure.into_store_error();
                if matches!(err, Error::Storage { .. } | Error::Io { .. }) {
                    return Err(err);
                }
                push_soul_finding(
                    &mut findings,
                    "subject_soul_closure_invalid",
                    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                );
            }
        }
    }

    // Verify no orphan Subject Soul layer documents exist outside verified manifests.
    for ns in subject_global_soul_namespaces() {
        for (layer_key, _) in snap.list_json_prefix(ns, "")? {
            if !referenced_layer_docs.contains(&(ns.to_string(), layer_key)) {
                push_soul_finding(&mut findings, "orphan_subject_soul_layer_document", ns);
            }
        }
    }

    // Verify every revision material row decodes, has canonical key, and is referenced by a Soul.
    for (mat_key, raw) in snap.list_json_prefix(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, "")? {
        let valid =
            bm_core::compact_runtime::json::from_value::<SubjectSoulRevisionMaterialV1>(raw)
                .ok()
                .is_some_and(|mat| {
                    mat.validate_contract().is_ok()
                        && subject_soul_revision_material_key(
                            &mat.memory_space_id,
                            &mat.subject_id,
                            &mat.soul_id,
                            mat.generation,
                            mat.revision,
                        )
                        .ok()
                        .as_deref()
                            == Some(mat_key.as_str())
                        && referenced_materials.contains(&mat_key)
                });
        if !valid {
            push_soul_finding(
                &mut findings,
                "invalid_or_orphan_subject_soul_revision_material",
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
            );
        }
    }

    // Verify every generation tombstone decodes, has canonical key, and is referenced by a Soul.
    for (tomb_key, raw) in snap.list_json_prefix(SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, "")? {
        let valid =
            bm_core::compact_runtime::json::from_value::<SubjectSoulGenerationTombstoneV1>(raw)
                .ok()
                .is_some_and(|doc| {
                    doc.validate_contract().is_ok()
                        && subject_soul_generation_tombstone_key(
                            &doc.memory_space_id,
                            &doc.subject_id,
                            &doc.soul_id,
                            doc.generation,
                        )
                        .ok()
                        .as_deref()
                            == Some(tomb_key.as_str())
                        && referenced_tombstones.contains(&tomb_key)
                });
        if !valid {
            push_soul_finding(
                &mut findings,
                "invalid_or_orphan_subject_soul_generation_tombstone",
                SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
            );
        }
    }

    // Verify every relationship projection is owned by a manifest, has canonical key,
    // and satisfies paired validate_contract(&rel, &mat) while propagating Storage/Io errors.
    for (proj_key, raw) in
        snap.list_json_prefix(SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE, "")?
    {
        if !referenced_projections.contains(&proj_key) {
            push_soul_finding(
                &mut findings,
                "orphan_subject_soul_relationship_projection",
                SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            );
            continue;
        }
        let Ok(proj) =
            bm_core::compact_runtime::json::from_value::<SubjectSoulRelationshipProjectionV1>(raw)
        else {
            push_soul_finding(
                &mut findings,
                "invalid_subject_soul_relationship_projection",
                SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            );
            continue;
        };
        let expected_key = subject_soul_relationship_projection_key(
            &proj.memory_space_id,
            &proj.subject_id,
            &proj.soul_id,
            &proj.relationship_id,
            proj.generation,
        )
        .ok();
        let rel_key = relationship_source_revision_key(
            &proj.memory_space_id,
            &proj.relationship_id,
            proj.relationship_source_revision,
        )
        .ok();
        let mat_key = subject_soul_revision_material_key(
            &proj.memory_space_id,
            &proj.subject_id,
            &proj.soul_id,
            proj.generation,
            proj.soul_revision,
        )
        .ok();
        let (Some(exp), Some(rk), Some(mk)) = (expected_key, rel_key, mat_key) else {
            push_soul_finding(
                &mut findings,
                "invalid_subject_soul_relationship_projection",
                SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            );
            continue;
        };
        if exp != proj_key {
            push_soul_finding(
                &mut findings,
                "noncanonical_subject_soul_relationship_projection_key",
                SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            );
            continue;
        }
        let rel_raw = snap.get_json(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, &rk)?;
        let mat_raw = snap.get_json(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, &mk)?;
        let valid = match (rel_raw, mat_raw) {
            (Some(rv), Some(mv)) => {
                let rel = bm_core::compact_runtime::json::from_value::<
                    RelationshipSourceConstitutionV1,
                >(rv)
                .ok();
                let mat =
                    bm_core::compact_runtime::json::from_value::<SubjectSoulRevisionMaterialV1>(mv)
                        .ok();
                match (rel, mat) {
                    (Some(r), Some(m)) => proj.validate_contract(&r, &m).is_ok(),
                    _ => false,
                }
            }
            _ => false,
        };
        if !valid {
            push_soul_finding(
                &mut findings,
                "invalid_subject_soul_relationship_projection",
                SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            );
        }
    }

    // Verify relationship source constitutions & scope manifests (canonical keys + bijection).
    let mut actual_rel_revs: BTreeMap<String, RelationshipSourceConstitutionV1> = BTreeMap::new();
    for (rel_key, raw) in snap.list_json_prefix(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, "")? {
        match bm_core::compact_runtime::json::from_value::<RelationshipSourceConstitutionV1>(raw) {
            Ok(doc)
                if doc.validate_contract().is_ok()
                    && relationship_source_revision_key(
                        &doc.memory_space_id,
                        &doc.relationship_id,
                        doc.revision,
                    )
                    .ok()
                    .as_deref()
                        == Some(rel_key.as_str()) =>
            {
                actual_rel_revs.insert(rel_key, doc);
            }
            _ => push_soul_finding(
                &mut findings,
                "invalid_relationship_source_constitution",
                RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
            ),
        }
    }
    let mut declared_rel_revs = BTreeSet::new();
    for (m_key, raw) in snap.list_json_prefix(RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE, "")? {
        let Ok(manifest) =
            bm_core::compact_runtime::json::from_value::<RelationshipSourceScopeManifestV1>(raw)
        else {
            push_soul_finding(
                &mut findings,
                "invalid_relationship_source_scope_manifest",
                RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        };
        let key_ok =
            relationship_source_scope_key(&manifest.memory_space_id, &manifest.relationship_id)
                .ok()
                .as_deref()
                == Some(m_key.as_str());
        let cur_key = relationship_source_revision_key(
            &manifest.memory_space_id,
            &manifest.relationship_id,
            manifest.current_revision,
        )
        .ok();
        let current_ok = cur_key.as_ref().is_some_and(|ck| {
            !manifest.retained_revision_refs.contains(ck)
                && actual_rel_revs.get(ck).is_some_and(|rev| {
                    bm_core::memory::validate_relationship_source_post_image(rev, &manifest).is_ok()
                })
        });
        let all_retained_present = manifest.retained_revision_refs.iter().all(|rk| {
            actual_rel_revs.get(rk).is_some_and(|rev| {
                rev.memory_space_id == manifest.memory_space_id
                    && rev.relationship_id == manifest.relationship_id
                    && rev.revision < manifest.current_revision
            })
        });
        if manifest.validate_contract().is_err() || !key_ok || !current_ok || !all_retained_present
        {
            push_soul_finding(
                &mut findings,
                "invalid_relationship_source_scope_manifest",
                RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        }
        if let Some(ck) = cur_key {
            declared_rel_revs.insert(ck);
        }
        declared_rel_revs.extend(manifest.retained_revision_refs);
    }
    if actual_rel_revs
        .keys()
        .any(|rk| !declared_rel_revs.contains(rk))
    {
        push_soul_finding(
            &mut findings,
            "orphan_relationship_source_constitution",
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
        );
    }

    // Verify durable operation result namespaces for Soul & Relationship control, including
    // exact parity with `memory_mutation_receipts`.
    for (op_key, raw) in snap.list_json_prefix(SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, "")? {
        let doc =
            bm_core::compact_runtime::json::from_value::<SubjectSoulDurableOperationResultV1>(raw)
                .ok();
        let valid = match doc {
            Some(doc)
                if doc.validate_contract().is_ok()
                    && subject_soul_operation_result_key(&doc.identity)
                        .ok()
                        .as_deref()
                        == Some(op_key.as_str()) =>
            {
                let receipt_raw = snap.get_json(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    &doc.identity.storage_key(),
                )?;
                receipt_raw
                    .and_then(|v| {
                        bm_core::compact_runtime::json::from_value::<MemoryMutationReceipt>(v).ok()
                    })
                    .is_some_and(|receipt| {
                        receipt.validate_contract().is_ok()
                            && receipt.identity == doc.identity
                            && doc.committed_report.transaction_id.as_deref()
                                == Some(receipt.transaction_id.as_str())
                            && doc.committed_report.durable_receipt_ref.as_deref()
                                == Some(receipt.audit_record_id.as_str())
                            && (!matches!(
                                doc.identity.operation_kind(),
                                MemoryMutationOperationKind::VisualMemoryWithdrawal
                                    | MemoryMutationOperationKind::RetiredSubjectResidueErase
                            ) || validate_composite_result(&receipt, Some(&doc)).is_ok())
                    })
            }
            _ => false,
        };
        if !valid {
            push_soul_finding(
                &mut findings,
                "invalid_subject_soul_operation_result",
                SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
            );
        }
    }
    for (op_key, raw) in
        snap.list_json_prefix(RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, "")?
    {
        let doc = bm_core::compact_runtime::json::from_value::<
            RelationshipSourceDurableOperationResultV1,
        >(raw)
        .ok();
        let valid = match doc {
            Some(doc)
                if doc.validate_contract().is_ok()
                    && relationship_source_operation_result_key(&doc.identity)
                        .ok()
                        .as_deref()
                        == Some(op_key.as_str()) =>
            {
                let receipt_raw = snap.get_json(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    &doc.identity.storage_key(),
                )?;
                receipt_raw
                    .and_then(|v| {
                        bm_core::compact_runtime::json::from_value::<MemoryMutationReceipt>(v).ok()
                    })
                    .is_some_and(|receipt| {
                        receipt.validate_contract().is_ok()
                            && receipt.identity == doc.identity
                            && doc.committed_report.transaction_id == receipt.transaction_id
                            && doc.committed_report.durable_receipt_ref == receipt.audit_record_id
                    })
            }
            _ => false,
        };
        if !valid {
            push_soul_finding(
                &mut findings,
                "invalid_relationship_source_operation_result",
                RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
            );
        }
    }

    Ok(findings)
}

impl DomainMaintenanceHook for SdkDomainMaintenanceHook {
    fn verify_domain(
        &self,
        snapshot: &dyn StorageSnapshot,
    ) -> Result<Vec<SqliteVerificationFinding>> {
        let mut findings = Vec::new();
        findings.extend(verify_subject_authority_in_snapshot(snapshot)?);
        findings.extend(verify_subject_soul_domain_in_snapshot(snapshot)?);
        findings.extend(TranscriptDomainMaintenanceHook.verify_domain(snapshot)?);
        findings.extend(RecallDomainVerifier.verify_domain(snapshot)?);
        findings.extend(PerceptionDomainVerifier.verify_domain(snapshot)?);
        findings
            .extend(ProceduralDomainVerifier::new(self.governed_budget).verify_domain(snapshot)?);
        Ok(findings)
    }

    fn plan_domain_repairs(&self, snapshot: &dyn StorageSnapshot) -> Result<Option<WriteBatch>> {
        TranscriptDomainMaintenanceHook.plan_domain_repairs(snapshot)
    }
}

impl ScopedStoragePlatform {
    pub(crate) fn domain_maintenance_hook(&self) -> SdkDomainMaintenanceHook {
        let report = self
            .runtime_budget_authority()
            .current_report(current_unix_secs().max(1));
        SdkDomainMaintenanceHook::from_runtime_budget(&report)
    }

    pub(crate) fn verify_sqlite(&self) -> Result<SqliteVerificationReport> {
        let hook = self.domain_maintenance_hook();
        self.storage.verify_sqlite(Some(&hook))
    }

    pub(crate) fn verify_sqlite_offline(
        config: &StoreBackendConfig,
    ) -> Result<SqliteVerificationReport> {
        let _mount_guard = acquire_sqlite_mount_guard(config)?;
        let hook = SdkDomainMaintenanceHook::for_config(config)?;
        MemoryStorage::verify_sqlite_offline(config, Some(&hook))
    }

    pub(crate) fn repair_sqlite(&self) -> Result<SqliteRepairOutcome> {
        let hook = self.domain_maintenance_hook();
        self.storage.repair_sqlite(Some(&hook))
    }

    pub(crate) fn compact_sqlite(&self) -> Result<SqliteCompactionReport> {
        if self.config().backend() != StoreBackendKind::Sqlite {
            return Err(Error::config_code(
                "storage_maintenance",
                "sqlite_maintenance_unsupported_on_backend",
            ));
        }
        let Some(mount_guard) = self._sqlite_mount_guard.as_ref() else {
            return Err(Error::config_code(
                "storage_sqlite_maintenance",
                "sqlite_compaction_requires_exclusive_handle",
            ));
        };
        let _live_guard = acquire_sqlite_live_compaction_guard(&mount_guard.key, self.config())?;
        let _tx_guard = self.lock_transaction("storage_sqlite_maintenance")?;
        let hook = self.domain_maintenance_hook();
        self.storage.compact_sqlite(Some(&hook))
    }
}

#[derive(Default)]
struct SqlitePathLeaseState {
    active_mounts: usize,
    maintenance_active: bool,
}

fn sqlite_lease_registry() -> &'static (Mutex<BTreeMap<PathBuf, SqlitePathLeaseState>>, Condvar) {
    static REGISTRY: OnceLock<(Mutex<BTreeMap<PathBuf, SqlitePathLeaseState>>, Condvar)> =
        OnceLock::new();
    REGISTRY.get_or_init(|| (Mutex::new(BTreeMap::new()), Condvar::new()))
}

pub(crate) fn canonical_sqlite_key(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut cur = normalized.as_path();
    let mut tail: Vec<OsString> = Vec::new();
    while let Some(parent) = cur.parent() {
        if let Ok(canon) = std::fs::canonicalize(cur) {
            let mut out = canon;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        } else {
            break;
        }
        cur = parent;
    }
    if let Ok(canon) = std::fs::canonicalize(cur) {
        let mut out = canon;
        for seg in tail.into_iter().rev() {
            out.push(seg);
        }
        return out;
    }
    normalized
}

pub(crate) struct SqliteMountGuard {
    key: PathBuf,
}

impl Drop for SqliteMountGuard {
    fn drop(&mut self) {
        let (lock, cv) = sqlite_lease_registry();
        if let Ok(mut map) = lock.lock() {
            if let Some(state) = map.get_mut(&self.key) {
                state.active_mounts = state.active_mounts.saturating_sub(1);
                if state.active_mounts == 0 && !state.maintenance_active {
                    map.remove(&self.key);
                }
            }
            cv.notify_all();
        }
    }
}

pub(crate) struct SqliteMaintenanceGuard {
    key: PathBuf,
}

impl Drop for SqliteMaintenanceGuard {
    fn drop(&mut self) {
        let (lock, cv) = sqlite_lease_registry();
        if let Ok(mut map) = lock.lock() {
            if let Some(state) = map.get_mut(&self.key) {
                state.maintenance_active = false;
                if state.active_mounts == 0 {
                    map.remove(&self.key);
                }
            }
            cv.notify_all();
        }
    }
}

pub(crate) fn acquire_sqlite_mount_guard(
    config: &StoreBackendConfig,
) -> Result<Option<SqliteMountGuard>> {
    if config.backend() != StoreBackendKind::Sqlite {
        return Ok(None);
    }
    let Some(path) = config.data_path() else {
        return Ok(None);
    };
    let key = canonical_sqlite_key(path);
    let deadline = Instant::now().checked_add(config.lock_timeout());
    let (lock, cv) = sqlite_lease_registry();
    let mut map = lock
        .lock()
        .map_err(|_| Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned"))?;
    loop {
        if !map.get(&key).is_some_and(|s| s.maintenance_active) {
            map.entry(key.clone()).or_default().active_mounts += 1;
            return Ok(Some(SqliteMountGuard { key }));
        }
        match deadline {
            None => {
                map = cv.wait(map).map_err(|_| {
                    Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned")
                })?;
            }
            Some(dl) => {
                let Some(rem) = dl.checked_duration_since(Instant::now()) else {
                    return Err(Error::config_code(
                        "storage_sqlite_maintenance",
                        "sqlite_maintenance_busy",
                    ));
                };
                let (guard, wait_res) = cv.wait_timeout(map, rem).map_err(|_| {
                    Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned")
                })?;
                map = guard;
                if wait_res.timed_out() && map.get(&key).is_some_and(|s| s.maintenance_active) {
                    return Err(Error::config_code(
                        "storage_sqlite_maintenance",
                        "sqlite_maintenance_busy",
                    ));
                }
            }
        }
    }
}

pub(crate) struct SqliteLiveCompactionGuard {
    key: PathBuf,
}

impl Drop for SqliteLiveCompactionGuard {
    fn drop(&mut self) {
        let (lock, cv) = sqlite_lease_registry();
        if let Ok(mut map) = lock.lock() {
            if let Some(state) = map.get_mut(&self.key) {
                state.maintenance_active = false;
                if state.active_mounts == 0 {
                    map.remove(&self.key);
                }
            }
            cv.notify_all();
        }
    }
}

pub(crate) fn acquire_sqlite_live_compaction_guard(
    key: &Path,
    config: &StoreBackendConfig,
) -> Result<SqliteLiveCompactionGuard> {
    let key = key.to_path_buf();
    let deadline = Instant::now().checked_add(config.lock_timeout());
    let (lock, cv) = sqlite_lease_registry();
    let mut map = lock
        .lock()
        .map_err(|_| Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned"))?;
    loop {
        let state = map.get(&key);
        if state.is_some_and(|s| s.maintenance_active) {
            match deadline {
                None => {
                    map = cv.wait(map).map_err(|_| {
                        Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned")
                    })?;
                }
                Some(dl) => {
                    let Some(rem) = dl.checked_duration_since(Instant::now()) else {
                        return Err(Error::config_code(
                            "storage_sqlite_maintenance",
                            "sqlite_maintenance_busy",
                        ));
                    };
                    let (guard, wait_res) = cv.wait_timeout(map, rem).map_err(|_| {
                        Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned")
                    })?;
                    map = guard;
                    if wait_res.timed_out() && map.get(&key).is_some_and(|s| s.maintenance_active) {
                        return Err(Error::config_code(
                            "storage_sqlite_maintenance",
                            "sqlite_maintenance_busy",
                        ));
                    }
                }
            }
            continue;
        }
        if state.map_or(0, |s| s.active_mounts) != 1 {
            return Err(Error::config_code(
                "storage_sqlite_maintenance",
                "sqlite_compaction_requires_exclusive_handle",
            ));
        }
        map.entry(key.clone()).or_default().maintenance_active = true;
        return Ok(SqliteLiveCompactionGuard { key });
    }
}

pub(crate) fn acquire_sqlite_maintenance_guard(
    config: &StoreBackendConfig,
) -> Result<SqliteMaintenanceGuard> {
    let path = config
        .data_path()
        .ok_or_else(|| Error::config_code("storage_maintenance", "sqlite_path_missing"))?;
    let key = canonical_sqlite_key(path);
    let deadline = Instant::now().checked_add(config.lock_timeout());
    let (lock, cv) = sqlite_lease_registry();
    let mut map = lock
        .lock()
        .map_err(|_| Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned"))?;
    loop {
        let busy = map
            .get(&key)
            .is_some_and(|s| s.active_mounts > 0 || s.maintenance_active);
        if !busy {
            map.entry(key.clone()).or_default().maintenance_active = true;
            return Ok(SqliteMaintenanceGuard { key });
        }
        match deadline {
            None => {
                map = cv.wait(map).map_err(|_| {
                    Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned")
                })?;
            }
            Some(dl) => {
                let Some(rem) = dl.checked_duration_since(Instant::now()) else {
                    return Err(Error::config_code(
                        "storage_sqlite_maintenance",
                        "sqlite_maintenance_busy",
                    ));
                };
                let (guard, wait_res) = cv.wait_timeout(map, rem).map_err(|_| {
                    Error::config_code("storage_sqlite_maintenance", "sqlite_lease_poisoned")
                })?;
                map = guard;
                if wait_res.timed_out()
                    && map
                        .get(&key)
                        .is_some_and(|s| s.active_mounts > 0 || s.maintenance_active)
                {
                    return Err(Error::config_code(
                        "storage_sqlite_maintenance",
                        "sqlite_maintenance_busy",
                    ));
                }
            }
        }
    }
}
