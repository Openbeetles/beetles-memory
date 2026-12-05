use super::*;
use bm_core::memory::{
    GovernedOwnerTermination, LongTermMemoryControlRevision, LongTermMemoryHeadManifest,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeBuilder,
    LongTermMemoryVersionScopeManifest, LongTermMemoryVersionTransitionBinding,
    LONG_TERM_CONTROL_REVISION_NAMESPACE,
};

/// Source and destination must use the same canonical root builder. Only the
/// current cross-owner transition component retains its immutable material bodies.
pub(in super::super) fn version_root(
    db: &Connection,
    capacity: StoreCapacityBudget,
    prior: &LongTermMemoryVersionScopeManifest,
    max_retained: usize,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<LongTermMemoryVersionScopeManifest> {
    // Archives already have a private on-volume work DB. Offline inspection passes
    // an OS-owned disposable database through the internal entry point instead.
    build(db, db, capacity, prior, max_retained, checkpoint)
}

pub(super) fn build(
    db: &Connection,
    scratch: &Connection,
    capacity: StoreCapacityBudget,
    root: &LongTermMemoryVersionScopeManifest,
    max_retained: usize,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<LongTermMemoryVersionScopeManifest> {
    scratch.execute_batch("CREATE TABLE IF NOT EXISTS version_owners(owner TEXT PRIMARY KEY,visited INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS version_unvisited ON version_owners(visited,owner);
        CREATE TABLE IF NOT EXISTS version_inputs(owner TEXT,ns TEXT,key TEXT,PRIMARY KEY(owner,ns,key)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS version_successors(owner TEXT,other TEXT,PRIMARY KEY(owner,other)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS version_purged(owner TEXT PRIMARY KEY) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS version_component(owner TEXT PRIMARY KEY) WITHOUT ROWID;
        DELETE FROM version_owners;DELETE FROM version_inputs;DELETE FROM version_successors;DELETE FROM version_purged;DELETE FROM version_component;").map_err(io)?;
    let mut seen = 0usize;
    let mut insert = |owner: &str, ns: &str, key: &str| -> Result<()> {
        scratch
            .prepare_cached("INSERT OR IGNORE INTO version_owners(owner) VALUES(?1)")
            .and_then(|mut s| s.execute([owner]))
            .map_err(io)?;
        scratch
            .prepare_cached("INSERT INTO version_inputs VALUES(?1,?2,?3)")
            .and_then(|mut s| s.execute([owner, ns, key]))
            .map_err(io)?;
        seen += 1;
        if seen % 32 == 0 {
            checkpoint()?;
        }
        Ok(())
    };
    for ns in [
        schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
    ] {
        let mut q=db.prepare_cached("SELECT key FROM bm_kv WHERE namespace=?1 AND value_json->>'$.memory_space_id'=?2 AND value_json->>'$.factual_owner_id'=?3 ORDER BY key").map_err(io)?;
        let mut rows = q
            .query(params![ns, root.memory_space_id, root.factual_owner_id])
            .map_err(io)?;
        while let Some(row) = rows.next().map_err(io)? {
            let key: String = row.get(0).map_err(io)?;
            let value = read(db, capacity, ns, &key)?;
            if ns == LONG_TERM_CONTROL_REVISION_NAMESPACE {
                let revision: LongTermMemoryControlRevision = typed(value)?;
                revision.validate_contract()?;
                let owner = &revision.transition.predecessor.owner_ref.owner_id;
                insert(owner, ns, &key)?;
                if matches!(
                    revision.transition.termination,
                    GovernedOwnerTermination::Deleted | GovernedOwnerTermination::Forgotten
                ) {
                    scratch
                        .prepare_cached("INSERT OR IGNORE INTO version_purged VALUES(?1)")
                        .and_then(|mut s| s.execute([owner]))
                        .map_err(io)?;
                }
                if let Some(other) = revision
                    .transition
                    .successor
                    .as_ref()
                    .map(|s| &s.owner_ref.owner_id)
                    .filter(|s| *s != owner)
                {
                    scratch
                        .prepare_cached(
                            "INSERT OR IGNORE INTO version_successors VALUES(?1,?2),(?2,?1)",
                        )
                        .and_then(|mut s| s.execute([owner, other]))
                        .map_err(io)?;
                }
            } else {
                let owner = value
                    .pointer("/owner_ref/owner_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("missing_version_owner"))?;
                insert(owner, ns, &key)?;
            }
        }
    }
    let mut builder = LongTermMemoryVersionScopeBuilder::new(
        &root.memory_space_id,
        &root.factual_owner_id,
        root.manifest_revision,
        max_retained,
    )?;
    loop {
        let first: Option<String> = scratch
            .query_row(
                "SELECT owner FROM version_owners WHERE visited=0 ORDER BY owner LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(io)?;
        let Some(first) = first else {
            break;
        };
        scratch
            .execute("DELETE FROM version_component", [])
            .map_err(io)?;
        scratch.execute("WITH RECURSIVE related(owner) AS (VALUES(?1) UNION SELECT s.other FROM related r JOIN version_successors s ON s.owner=r.owner) INSERT INTO version_component SELECT owner FROM related",[first]).map_err(io)?;
        let mut q=scratch.prepare_cached("SELECT i.ns,i.key FROM version_component c JOIN version_inputs i ON i.owner=c.owner WHERE i.ns!=?1 OR NOT EXISTS(SELECT 1 FROM version_purged p WHERE p.owner=c.owner) ORDER BY c.owner,i.ns,i.key").map_err(io)?;
        let mut rows = q
            .query([LONG_TERM_CONTROL_REVISION_NAMESPACE])
            .map_err(io)?;
        let mut remaining = capacity.snapshot_max_bytes;
        let (mut heads, mut materials, mut transitions, mut bindings) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        while let Some(row) = rows.next().map_err(io)? {
            let (ns, key): (String, String) = (row.get(0).map_err(io)?, row.get(1).map_err(io)?);
            remaining = remaining
                .checked_sub(ns.len() + key.len())
                .ok_or_else(cell::VerificationImage::full)?;
            let (bytes, value) = cell::json_with_size(
                db,
                &ns,
                &key,
                remaining,
                STAGE,
                cell::VerificationImage::full,
            )?
            .ok_or_else(|| invalid("version_component_changed"))?;
            remaining -= bytes;
            if heads.len() + materials.len() + transitions.len() >= capacity.kv_max_entries {
                return Err(cell::VerificationImage::full());
            }
            if ns == schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE {
                heads.push(typed::<LongTermMemoryHeadManifest>(value)?);
            } else if ns == schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
                let material: LongTermMemoryVersionMaterial = typed(value)?;
                if material
                    .governed_content
                    .control_barrier_scope_revision
                    .is_some_and(|r| r == 0 || r > root.manifest_revision)
                {
                    return Err(invalid("material_control_barrier_exceeds_root"));
                }
                materials.push(material);
            } else {
                let revision: LongTermMemoryControlRevision = typed(value)?;
                bindings.push(LongTermMemoryVersionTransitionBinding::new(
                    revision.transition.predecessor.clone(),
                    key,
                    revision.content_digest,
                )?);
                transitions.push(revision.transition);
            }
        }
        builder.observe_component(&heads, &materials, &transitions, &bindings)?;
        scratch.execute("UPDATE version_owners SET visited=1 WHERE owner IN (SELECT owner FROM version_component)",[]).map_err(io)?;
        checkpoint()?;
    }
    builder.finish()
}
