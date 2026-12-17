//! Derive the authorized public image from the already validated subject graph.
//! Large owner bodies never share a buffer. The on-disk owner set also names the
//! exact long-term addresses whose historical events cannot be disclosed.
use super::*;
use crate::store_internal::schema::{
    ControlPlaneScopeManifest, GovernedEvidenceSourceClaimManifest,
};
use crate::{
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE as EVIDENCE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE as CLAIM_ROOT,
    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE as CLAIM,
};
use bm_core::memory::*;

pub(super) fn project(
    graph: &Graph<'_>,
    retain: usize,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<bool> {
    let work = graph.work;
    work.db().execute_batch("CREATE TABLE private_events(namespace TEXT,key TEXT,PRIMARY KEY(namespace,key)) WITHOUT ROWID;
         CREATE TABLE denied(owner TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE connected(owner TEXT,neighbor TEXT,PRIMARY KEY(owner,neighbor)) WITHOUT ROWID;
         CREATE TABLE public_owners(plane TEXT,owner TEXT,revision TEXT,PRIMARY KEY(plane,owner)) WITHOUT ROWID;").map_err(sql)?;
    let mut removed = prune_private_versions(graph, retain, checkpoint)?;
    for ns in graph.names {
        work.each_key(ns,graph.capacity,checkpoint,|key,value|{
            let doc=StoreSnapshotJsonDoc{namespace:ns.clone(),key:key.into(),value};
            if crate::snapshot_doc_requires_private_export(&doc)
                || matches!(
                    ns.as_str(),
                    CONVERSATION_RECALL_MANIFEST_NAMESPACE
                        | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
                        | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
                        | crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE
                        | crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        | crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                        | crate::store_internal::unified_transcript::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE
                )
            {
                removed |= matches!(ns.as_str(),EVIDENCE|schema::RUNTIME_SKILL_RECORD_NAMESPACE|schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE);
                return work.remove(ns,key)
            }
            let owner=match ns.as_str(){
                EVIDENCE => {let d:GovernedEvidenceDocument=decode(doc.value)?;Some((GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument,d.document_id),d.owner_revision))}
                schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => {let m:LongTermMemoryVersionMaterial=decode(doc.value)?;Some((m.owner_ref,m.owner_revision))}
                schema::RUNTIME_SKILL_RECORD_NAMESPACE=>{let s:bm_core::skills::RuntimeSkillOwnerRecord=decode(doc.value)?;Some((s.owner_ref,s.owner_revision))}
                _=>None
            };
            if let Some((owner,revision))=owner {
                work.db().prepare_cached("INSERT INTO public_owners VALUES(?1,?2,?3) ON CONFLICT(plane,owner) DO UPDATE SET revision=max(revision,excluded.revision)")
                    .and_then(|mut q|q.execute(params![owner.owner_plane.as_str(),owner.owner_id,format!("{revision:020}")])).map_err(sql)?;
            }
            Ok(())
        })?;
    }
    filter_sources_and_facets(graph, checkpoint)?;
    if removed {
        rebuild_graph(graph, checkpoint)?;
    }
    disclosure::rebuild_recall(graph, checkpoint)?;
    Ok(removed)
}

fn exists(work: &Work, ns: &str, key: &str) -> Result<bool> {
    work.db()
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace=?1 AND key=?2)")
        .and_then(|mut q| q.query_row([ns, key], |r| r.get(0)))
        .map_err(sql)
}
fn denied(work: &Work, owner: &str) -> Result<bool> {
    work.db()
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM denied WHERE owner=?1)")
        .and_then(|mut q| q.query_row([owner], |r| r.get(0)))
        .map_err(sql)
}
fn owner_revision(work: &Work, owner: &GovernedMemoryOwnerRef) -> Result<Option<u64>> {
    let revision: Option<String> = work
        .db()
        .prepare_cached("SELECT revision FROM public_owners WHERE plane=?1 AND owner=?2")
        .and_then(|mut q| {
            q.query_row(params![owner.owner_plane.as_str(), owner.owner_id], |r| {
                r.get(0)
            })
            .optional()
        })
        .map_err(sql)?;
    revision
        .map(|r| {
            r.parse()
                .map_err(|_| invalid("invalid_projected_owner_revision"))
        })
        .transpose()
}

fn prune_private_versions(
    graph: &Graph<'_>,
    retained: usize,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<bool> {
    let (w, cap) = (graph.work, graph.capacity);
    w.each_key(
        schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        cap,
        checkpoint,
        |_, value| {
            let m: LongTermMemoryVersionMaterial = decode(value)?;
            if !m.privacy_class.projection_content_allowed()
                || !m.governed_content.perception_sources.is_empty()
            {
                w.db()
                    .prepare_cached("INSERT OR IGNORE INTO denied VALUES(?1)")
                    .and_then(|mut q| q.execute([m.owner_ref.owner_id]))
                    .map_err(sql)?;
            }
            Ok(())
        },
    )?;
    if !w
        .db()
        .query_row("SELECT EXISTS(SELECT 1 FROM denied)", [], |r| {
            r.get::<_, bool>(0)
        })
        .map_err(sql)?
    {
        return Ok(false);
    }
    w.each_key(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        cap,
        checkpoint,
        |_, value| {
            let r: LongTermMemoryControlRevision = decode(value)?;
            if let Some(next) = r.transition.successor {
                let prior = r.transition.predecessor.owner_ref.owner_id;
                w.db()
                    .prepare_cached("INSERT OR IGNORE INTO connected VALUES(?1,?2),(?2,?1)")
                    .and_then(|mut q| q.execute([prior, next.owner_ref.owner_id]))
                    .map_err(sql)?;
            }
            Ok(())
        },
    )?;
    w.db().execute_batch("WITH RECURSIVE related(owner) AS (SELECT owner FROM denied UNION SELECT neighbor FROM connected JOIN related USING(owner)) INSERT OR IGNORE INTO denied SELECT owner FROM related").map_err(sql)?;
    for ns in [
        schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    ] {
        w.each_key(ns, cap, checkpoint, |key, value| {
            let hide = match ns {
                schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => denied(
                    w,
                    &decode::<LongTermMemoryVersionMaterial>(value)?
                        .owner_ref
                        .owner_id,
                )?,
                schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE => denied(
                    w,
                    &decode::<LongTermMemoryHeadManifest>(value)?
                        .owner_ref
                        .owner_id,
                )?,
                LONG_TERM_CONTROL_REVISION_NAMESPACE => denied(
                    w,
                    &decode::<LongTermMemoryControlRevision>(value)?
                        .transition
                        .predecessor
                        .owner_ref
                        .owner_id,
                )?,
                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                    denied(w, &decode::<LongTermMemoryTombstone>(value)?.record_id)?
                }
                _ => {
                    let audit: LongTermMemoryControlAuditEvent = decode(value)?;
                    let mut hidden = false;
                    for effect in audit.effects {
                        let owner = match effect {
                            ControlEffectRef::Revision { transition, .. } => {
                                transition.predecessor.owner_ref.owner_id
                            }
                            ControlEffectRef::Tombstone { record_id, .. } => record_id,
                            ControlEffectRef::Policy { .. } => continue,
                        };
                        if denied(w, &owner)? {
                            hidden = true;
                            break;
                        }
                    }
                    hidden
                }
            };
            if hide {
                w.db()
                    .prepare_cached("INSERT INTO private_events VALUES(?1,?2)")
                    .and_then(|mut q| q.execute([ns, key]))
                    .map_err(sql)?;
                w.remove(ns, key)?;
            }
            Ok(())
        })?;
    }
    let ns = schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    let roots = w.keys(ns, "", 2)?;
    if roots.len() != 1 {
        return Err(invalid("private_version_source_root_missing"));
    }
    let key = &roots[0];
    let prior = decode(
        w.get(ns, key, cap)?
            .ok_or_else(|| invalid("private_version_source_root_missing"))?,
    )?;
    let root = verify_factual::version_root(w.db(), cap, &prior, retained, checkpoint)?;
    if root.head_count == 0 && root.material_count == 0 && root.transition_count == 0 {
        w.remove(ns, key)?;
    } else {
        w.put(ns, key, &serde_json::to_value(root).map_err(json)?)?;
    }
    let ns = schema::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE;
    w.each_key(ns, cap, checkpoint, |key, value| {
        let original: ControlPlaneScopeManifest = decode(value)?;
        let entries = keep(original.entries, |e| exists(w, &e.namespace, &e.key))?;
        if entries.is_empty() {
            return w.remove(ns, key);
        }
        let root = ControlPlaneScopeManifest::build(
            original.revision,
            &original.memory_space_id,
            &original.mounted_subject_id,
            entries,
            cap.kv_max_entries,
        )?;
        w.put(ns, key, &serde_json::to_value(root).map_err(json)?)
    })?;
    Ok(true)
}

fn keep<T>(rows: Vec<T>, mut permits: impl FnMut(&T) -> Result<bool>) -> Result<Vec<T>> {
    rows.into_iter()
        .filter_map(|row| match permits(&row) {
            Ok(true) => Some(Ok(row)),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}

fn filter_sources_and_facets(
    graph: &Graph<'_>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let (w, cap) = (graph.work, graph.capacity);
    w.each_key(CLAIM, cap, checkpoint, |key, value| {
        let claim: GovernedEvidenceSourceRef = decode(value)?;
        if owner_revision(w, &claim.owner_ref)?.is_none() {
            w.remove(CLAIM, key)?;
        }
        Ok(())
    })?;
    w.each_key(CLAIM_ROOT, cap, checkpoint, |key, value| {
        let root: GovernedEvidenceSourceClaimManifest = decode(value)?;
        let actual = keep(root.owner_claim_bindings, |b| {
            exists(w, EVIDENCE, &b.owner_physical_key)
        })?;
        if actual.is_empty() {
            return w.remove(CLAIM_ROOT, key);
        }
        if actual.len() != root.owner_count {
            let rebuilt = GovernedEvidenceSourceClaimManifest::build(
                &root.memory_space_id,
                &root.mounted_subject_id,
                actual,
                cap.kv_max_entries,
            )?;
            w.put(
                CLAIM_ROOT,
                key,
                &serde_json::to_value(rebuilt).map_err(json)?,
            )?;
        }
        Ok(())
    })?;
    w.each_key(
        MEMORY_FACET_INDEX_NAMESPACE,
        cap,
        checkpoint,
        |key, value| {
            let facet: MemoryFacetIndexDoc = decode(value)?;
            if owner_revision(w, &facet.owner_ref)?.is_none() {
                w.remove(MEMORY_FACET_INDEX_NAMESPACE, key)?;
            }
            Ok(())
        },
    )?;
    let ns = MEMORY_FACET_POSTING_NAMESPACE;
    w.each_key(ns, cap, checkpoint, |key, value| {
        if value.get("posting_revisions").is_some() {
            return Ok(());
        }
        let mut post: MemoryFacetPostingDoc = decode(value)?;
        let old = post.owner_versions.len();
        post.owner_versions = keep(post.owner_versions, |v| {
            Ok(owner_revision(w, &v.owner_ref)?.is_some())
        })?;
        if post.owner_versions.is_empty() {
            w.remove(ns, key)?;
        } else if post.owner_versions.len() != old {
            w.put(ns, key, &serde_json::to_value(post).map_err(json)?)?;
        }
        Ok(())
    })?;
    for lane in [&graph.scope.memory_space_id, graph.subject] {
        let key = memory_facet_manifest_key(&graph.scope.memory_space_id, lane)
            .map_err(|e| Error::config(STAGE, format!("{e:?}")))?;
        let Some(value) = w.get(ns, &key, cap)? else {
            continue;
        };
        let mut root: MemoryFacetIndexManifest = decode(value)?;
        root.owner_versions = keep(root.owner_versions, |r| {
            Ok(owner_revision(w, &r.owner_ref)?.is_some())
        })?;
        root.posting_revisions = keep(root.posting_revisions, |r| exists(w, ns, &r.posting_key))?;
        if root.owner_versions.is_empty() {
            w.remove(ns, &key)?;
        } else if root.owner_versions.len() != root.owner_doc_count
            || root.posting_revisions.len() != root.posting_doc_count
        {
            root.owner_doc_count = root.owner_versions.len();
            root.posting_doc_count = root.posting_revisions.len();
            w.put(ns, &key, &serde_json::to_value(root).map_err(json)?)?;
        }
    }
    Ok(())
}

fn rebuild_graph(graph: &Graph<'_>, checkpoint: &mut dyn FnMut() -> Result<()>) -> Result<()> {
    let (w, cap) = (graph.work, graph.capacity);
    let root = graph.read(|db| {
        read_store_manifest(db, None)?.ok_or_else(|| invalid("source_manifest_missing"))
    })?;
    let mut snapshot = crate::StoreSnapshot::new(root, Vec::new(), Vec::new(), Vec::new());
    let mut room = cap.snapshot_max_bytes;
    for ns in graph
        .names
        .iter()
        .filter(|ns| crate::is_memory_graph_namespace(ns))
    {
        w.each_key(ns, cap, checkpoint, |key, value| {
            // Only graph inputs are needed to derive indexes, revision and membership again.
            if matches!(
                ns.as_str(),
                MEMORY_GRAPH_MANIFEST_NAMESPACE
                    | MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
                    | MEMORY_GRAPH_NODE_NAMESPACE
                    | MEMORY_GRAPH_EDGE_NAMESPACE
                    | MEMORY_GRAPH_BACKLINK_NAMESPACE
            ) {
                let bytes = transaction::serialized_len(&value)?;
                room = room
                    .checked_sub(ns.len() + key.len())
                    .and_then(|v| v.checked_sub(bytes))
                    .ok_or_else(cell::VerificationImage::full)?;
                snapshot.json_docs.push(StoreSnapshotJsonDoc {
                    namespace: ns.clone(),
                    key: key.into(),
                    value,
                });
            }
            w.remove(ns, key)
        })?;
    }
    crate::archive_thick_closure::rebuild_graph_with_owners(
        &mut snapshot,
        &crate::MemorySpaceScope {
            memory_space_id: graph.scope.memory_space_id.clone(),
            mounted_subject_id: graph.subject.into(),
        },
        |owner| Ok(owner_revision(w, owner)?.is_some()),
        |owner| owner_revision(w, owner)?.ok_or_else(|| invalid("graph_owner_missing")),
    )?;
    for doc in snapshot.json_docs {
        w.put(&doc.namespace, &doc.key, &doc.value)?;
    }
    Ok(())
}
