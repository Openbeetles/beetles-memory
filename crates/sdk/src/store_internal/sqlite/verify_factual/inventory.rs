use super::*;
use bm_core::memory::*;
use schema::{
    ControlPlaneScopeManifest, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest,
};

pub(super) fn initialize(scratch: &Connection) -> Result<()> {
    scratch.execute_batch("CREATE TABLE IF NOT EXISTS factual_scope_owners(space TEXT,subject TEXT,plane TEXT,owner TEXT,PRIMARY KEY(space,subject,plane,owner)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS factual_topology(space TEXT,subject TEXT,ns TEXT,key TEXT,PRIMARY KEY(space,subject,ns,key)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS factual_topology_key ON factual_topology(ns,key);
        CREATE TABLE IF NOT EXISTS factual_claims(ns TEXT,key TEXT,PRIMARY KEY(ns,key)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS factual_policy_id(id TEXT PRIMARY KEY) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS factual_version_roots(space TEXT,owner TEXT,PRIMARY KEY(space,owner)) WITHOUT ROWID;
        DELETE FROM factual_scope_owners; DELETE FROM factual_topology; DELETE FROM factual_claims; DELETE FROM factual_policy_id; DELETE FROM factual_version_roots;").map_err(io)
}
fn claim(s: &Connection, ns: &str, key: &str) -> Result<()> {
    if s.prepare_cached("INSERT OR IGNORE INTO factual_claims VALUES(?1,?2)")
        .and_then(|mut q| q.execute([ns, key]))
        .map_err(io)?
        != 1
    {
        return Err(invalid("factual_address_claimed_by_multiple_manifests"));
    }
    Ok(())
}
pub(super) fn control(
    db: &Connection,
    s: &Connection,
    capacity: StoreCapacityBudget,
    scope: Option<&crate::StoreScopedProjectionScope>,
    key: &str,
    v: Value,
) -> Result<()> {
    let m: ControlPlaneScopeManifest = typed(v)?;
    m.validate(capacity.kv_max_entries)?;
    if m.physical_key != key
        || schema::control_plane_scope_manifest_key(&m.memory_space_id, &m.mounted_subject_id)?
            != key
        || scope.is_some_and(|scope| {
            scope.mounted_subject_id().is_none()
                || m.memory_space_id != scope.memory_space_id
                || m.mounted_subject_id != scope.memory_space_id
        })
    {
        return Err(invalid("control_manifest_scope_mismatch"));
    }
    for entry in m.entries {
        claim(s, &entry.namespace, &entry.key)?;
        let v = read(db, capacity, &entry.namespace, &entry.key)?;
        entry.validate_value(&v)?;
        platform::validate_control_document_for_scope(
            &entry.namespace,
            &entry.key,
            &v,
            &m.memory_space_id,
            &m.mounted_subject_id,
        )?;
        if entry.namespace == LONG_TERM_GOVERNANCE_POLICY_NAMESPACE {
            let id = platform::governance_policy_identity(&v)?;
            if s.prepare_cached("INSERT OR IGNORE INTO factual_policy_id VALUES(?1)")
                .and_then(|mut q| q.execute([id]))
                .map_err(io)?
                != 1
            {
                return Err(Error::conflict(
                    "long_term_policy_duplicate",
                    "duplicate governed policy identity",
                ));
            }
        }
    }
    Ok(())
}
pub(super) fn evidence(
    db: &Connection,
    s: &Connection,
    capacity: StoreCapacityBudget,
    scope: Option<&crate::StoreScopedProjectionScope>,
    key: &str,
    v: Value,
) -> Result<()> {
    let manifest: GovernedEvidenceSourceClaimManifest = typed(v)?;
    if manifest.physical_key != key
        || schema::governed_evidence_source_claim_manifest_key(
            &manifest.memory_space_id,
            &manifest.mounted_subject_id,
        )? != key
        || scope.is_some_and(|scope| scope.memory_space_id != manifest.memory_space_id)
    {
        return Err(invalid("evidence_manifest_scope_mismatch"));
    }
    if manifest.owner_keys.len() > capacity.kv_max_entries {
        return Err(cell::VerificationImage::full());
    }
    let mut bindings = Vec::with_capacity(manifest.owner_keys.len());
    for owner_key in &manifest.owner_keys {
        let owner: GovernedEvidenceDocument = typed(read(
            db,
            capacity,
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
            owner_key,
        )?)?;
        if owner.physical_key != *owner_key
            || owner.memory_space_id != manifest.memory_space_id
            || owner.mounted_subject_id != manifest.mounted_subject_id
        {
            return Err(invalid("evidence_owner_scope_mismatch"));
        }
        let expected = governed_evidence_source_ref_from_document(&owner)
            .map_err(|e| Error::config(STAGE, format!("{e:?}")))?;
        let exact: GovernedEvidenceSourceRef = typed(read(
            db,
            capacity,
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
            &expected.physical_key,
        )?)?;
        if exact != expected {
            return Err(invalid("evidence_source_owner_mismatch"));
        }
        let binding = GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &exact)?;
        claim(s, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, owner_key)?;
        claim(
            s,
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
            &expected.physical_key,
        )?;
        bindings.push(binding);
    }
    manifest.validate_exact(
        &manifest.memory_space_id,
        &manifest.mounted_subject_id,
        bindings,
        capacity.kv_max_entries,
    )
}
pub(super) fn claimed(s: &Connection, ns: &str, key: &str) -> Result<()> {
    let present: bool = s
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM factual_claims WHERE ns=?1 AND key=?2)")
        .and_then(|mut q| q.query_row([ns, key], |r| r.get(0)))
        .map_err(io)?;
    if !present {
        return Err(invalid("factual_authority_missing_from_exact_manifest"));
    }
    Ok(())
}
