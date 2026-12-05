//! Validate factual authorities by owner, retaining compact topology separately.
use super::*;
use crate::store_internal::{
    error::SqliteVerificationReport,
    platform,
    schema::{self, StoreJsonDecoderKind as Kind},
};
use crate::{GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE};

mod inventory;
mod topology;
mod version_root;
pub(super) use version_root::version_root;
const STAGE: &str = "sqlite_store_verify";
fn io(e: rusqlite::Error) -> Error {
    Error::storage(STAGE, e)
}
fn invalid(reason: &'static str) -> Error {
    Error::config_code("store_snapshot_import", reason)
}
fn typed<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value(v).map_err(|e| Error::config(STAGE, e.to_string()))
}
fn read(db: &Connection, cap: StoreCapacityBudget, ns: &str, key: &str) -> Result<Value> {
    cell::json(db, ns, key, cap.snapshot_max_bytes, STAGE)?
        .ok_or_else(|| invalid("missing_factual_authority"))
}

fn participates(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::MemoryFacetIndex
            | Kind::MemoryFacetPosting
            | Kind::MemoryGraphNode
            | Kind::MemoryGraphEdge
            | Kind::MemoryGraphBacklink
            | Kind::MemoryGraphRecallIndex
            | Kind::MemoryGraphRevision
            | Kind::MemoryGraphManifest
            | Kind::MemoryGraphNodeMembership
            | Kind::MemoryGraphEdgeMembership
            | Kind::MemoryGraphBacklinkMembership
            | Kind::LongTermControlRevision
            | Kind::LongTermControlTombstone
            | Kind::LongTermGovernancePolicy
            | Kind::LongTermControlAudit
            | Kind::ControlPlaneScopeManifest
            | Kind::LongTermVersionMaterial
            | Kind::LongTermHeadManifest
            | Kind::LongTermVersionScopeManifest
            | Kind::GovernedEvidenceDocument
            | Kind::GovernedEvidenceSourceRef
            | Kind::GovernedEvidenceSourceClaimManifest
    )
}

pub(super) fn owns(ns: &str) -> bool {
    schema::STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .any(|r| r.namespace == ns && participates(r.decoder_kind))
}

fn visit_keys(
    db: &Connection,
    ns: &str,
    checkpoint: &mut dyn FnMut() -> Result<()>,
    mut visit: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let mut q = db
        .prepare_cached("SELECT key FROM bm_kv WHERE namespace=?1 ORDER BY key")
        .map_err(io)?;
    let mut rows = q.query([ns]).map_err(io)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(io)? {
        let key: String = row.get(0).map_err(io)?;
        visit(&key)?;
        count += 1;
        if count % 64 == 0 {
            checkpoint()?;
        }
    }
    checkpoint()
}

pub(super) fn inspect(
    db: &Connection,
    capacity: StoreCapacityBudget,
    governed: &bm_core::budget::GovernedStateRuntimeBudget,
    report: &mut SqliteVerificationReport,
) -> Result<bool> {
    let scratch = Connection::open("").map_err(io)?;
    scratch
        .execute_batch("PRAGMA journal_mode=OFF; PRAGMA cache_size=-1024;")
        .map_err(io)?;
    match verify(
        db,
        &scratch,
        capacity,
        governed.max_retained_long_term_revisions_per_owner,
        None,
        &mut || Ok(()),
    ) {
        Ok(()) => Ok(true),
        Err(e @ (Error::Storage { .. } | Error::Io { .. })) => Err(e),
        Err(e) => {
            verify::finding(report, e.stage(), None, None, false);
            Ok(e.stage() != verify_stream::UNVERIFIED_DOMAIN)
        }
    }
}

pub(super) fn project(
    db: &Connection,
    capacity: StoreCapacityBudget,
    scope: &crate::StoreScopedProjectionScope,
    retained: usize,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    verify(db, db, capacity, retained, Some(scope), checkpoint)
}

fn verify(
    db: &Connection,
    index: &Connection,
    capacity: StoreCapacityBudget,
    retained: usize,
    scope: Option<&crate::StoreScopedProjectionScope>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    use bm_core::memory::*;
    inventory::initialize(index)?;
    for spec in schema::STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .filter(|s| participates(s.decoder_kind))
    {
        let ns = spec.namespace;
        visit_keys(db, ns, checkpoint, |key| {
            let kind = spec.decoder_kind;
            if matches!(
                kind,
                Kind::MemoryGraphNode
                    | Kind::MemoryGraphBacklink
                    | Kind::MemoryGraphEdge
                    | Kind::LongTermControlAudit
                    | Kind::LongTermControlTombstone
                    | Kind::LongTermGovernancePolicy
                    | Kind::GovernedEvidenceSourceRef
            ) {
                return Ok(());
            }
            let value = read(db, capacity, ns, key)?;
            topology::collect(index, kind, ns, key, &value)?;
            match kind {
                Kind::ControlPlaneScopeManifest => {
                    inventory::control(db, index, capacity, scope, key, value)?
                }
                Kind::GovernedEvidenceSourceClaimManifest => {
                    inventory::evidence(db, index, capacity, scope, key, value)?
                }
                Kind::LongTermVersionScopeManifest
                | Kind::LongTermVersionMaterial
                | Kind::LongTermHeadManifest
                | Kind::LongTermControlRevision => {
                    if kind == Kind::LongTermControlRevision {
                        let r: LongTermMemoryControlRevision = typed(value.clone())?;
                        if matches!(
                            r.transition.termination,
                            GovernedOwnerTermination::Deleted | GovernedOwnerTermination::Forgotten
                        ) {
                            return Ok(());
                        }
                    }
                    let space = value
                        .get("memory_space_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid("missing_version_scope"))?;
                    let owner = value
                        .get("factual_owner_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid("missing_version_scope_owner"))?;
                    index
                        .prepare_cached("INSERT OR IGNORE INTO factual_version_roots VALUES(?1,?2)")
                        .and_then(|mut q| q.execute([space, owner]))
                        .map_err(io)?;
                }
                _ => {}
            }
            Ok(())
        })?;
    }
    for ns in [
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
    ] {
        visit_keys(db, ns, checkpoint, |key| inventory::claimed(index, ns, key))?;
    }
    let mut q = index
        .prepare_cached("SELECT space,owner FROM factual_version_roots ORDER BY space,owner")
        .map_err(io)?;
    let mut rows = q.query([]).map_err(io)?;
    while let Some(row) = rows.next().map_err(io)? {
        let (space, owner): (String, String) = (row.get(0).map_err(io)?, row.get(1).map_err(io)?);
        let key = long_term_version_scope_manifest_key(&space, &owner)?;
        let stored: LongTermMemoryVersionScopeManifest = typed(read(
            db,
            capacity,
            schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &key,
        )?)?;
        if stored.physical_key != key
            || stored != version_root::build(db, index, capacity, &stored, retained, checkpoint)?
        {
            return Err(invalid("version_scope_closure_mismatch"));
        }
    }
    topology::verify(db, index, capacity, checkpoint)
}
