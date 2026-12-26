//! Export one subject as a bounded walk over its actual roots. The
//! transient on-disk graph keeps deduplication and disclosure independent of
//! both the number of subjects in the Store and the size of one conversation.
use super::*;
use crate::store_internal::{
    recall_index::*, schema, transaction, transcript_query, ArchiveDataRow, ArchiveDocumentPolicy,
    StoreScopedProjectionScope,
};
use bm_core::memory::{ConversationCatalogHead, ConversationKey, TranscriptTurnRecord};
use serde::de::DeserializeOwned;

mod disclosure;
mod public;
mod transcript;
mod work;
use work::Work;

const STAGE: &str = "store_scoped_archive_documents";
fn sql(error: rusqlite::Error) -> Error {
    map_transaction_error(STAGE, error)
}
fn json(error: serde_json::Error) -> Error {
    Error::config(STAGE, error.to_string())
}
fn invalid(code: &'static str) -> Error {
    Error::config_code(STAGE, code)
}
fn decode<T: DeserializeOwned>(value: impl std::borrow::Borrow<Value>) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value.borrow()).map_err(json)
}
fn page_size(capacity: StoreCapacityBudget) -> usize {
    capacity
        .kv_max_entries
        .min(64)
        .min(capacity.snapshot_max_bytes / capacity.logical_key_max_bytes.max(1) / 2)
        .max(1)
}
type Stamp = ([u8; 16], u64);

pub(super) enum DocumentRevision<'a> {
    Source(&'a Stamp),
    MountedTarget(&'a Stamp),
}

impl SqliteStoreEngine {
    pub(crate) fn visit_subject_archive_documents(
        &self,
        stamp: &Stamp,
        scope: &StoreScopedProjectionScope,
        capacity: crate::StoreCapacityBudget,
        policy: ArchiveDocumentPolicy,
        workspace: &Path,
        emit: &mut dyn FnMut(ArchiveDataRow) -> Result<()>,
        checkpoint: &mut dyn FnMut() -> Result<()>,
    ) -> Result<SubjectArchiveDisclosure> {
        self.visit_archive_documents_at(
            DocumentRevision::Source(stamp),
            scope,
            capacity,
            policy,
            workspace,
            emit,
            checkpoint,
        )
    }

    pub(super) fn visit_archive_documents_at(
        &self,
        revision: DocumentRevision<'_>,
        scope: &StoreScopedProjectionScope,
        capacity: StoreCapacityBudget,
        policy: ArchiveDocumentPolicy,
        workspace: &Path,
        emit: &mut dyn FnMut(ArchiveDataRow) -> Result<()>,
        checkpoint: &mut dyn FnMut() -> Result<()>,
    ) -> Result<SubjectArchiveDisclosure> {
        let subject = scope
            .mounted_subject_id()
            .ok_or_else(|| invalid("subject_scope_required"))?;
        let work = Work::new(workspace)?;
        let checkpoint = &mut || {
            checkpoint()?;
            work.refresh_volume_limit()
        };
        let names = schema::store_memory_space_archive_json_namespaces()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let graph = Graph {
            source: self,
            revision,
            scope,
            subject,
            capacity,
            retained_revisions_per_owner: policy.retained_revisions_per_owner(),
            work: &work,
            names: &names,
        };
        graph.roots(policy, checkpoint)?;
        graph.discover(checkpoint)?;
        transcript::validate(&graph, checkpoint)?;
        disclosure::project(&graph, policy.visual(), checkpoint)?;
        let removed_governed = match policy {
            ArchiveDocumentPolicy::Public {
                retained_revisions_per_owner,
            } => public::project(&graph, retained_revisions_per_owner, checkpoint)?,
            ArchiveDocumentPolicy::Private { .. } => false,
        };
        for ns in schema::store_memory_space_archive_json_namespaces().collect::<BTreeSet<_>>() {
            work.each_key(ns, capacity, checkpoint, |key, value| {
                emit(ArchiveDataRow::Json(StoreSnapshotJsonDoc {
                    namespace: ns.into(),
                    key: key.into(),
                    value,
                }))
            })?;
        }
        if matches!(policy, ArchiveDocumentPolicy::Private { .. }) {
            disclosure::emit_transcript_blobs(&graph, emit, checkpoint)?;
        }
        if policy.visual() {
            disclosure::emit_media(&graph, emit, checkpoint)?;
        }
        graph.read(|_| Ok(()))?;
        Ok(SubjectArchiveDisclosure {
            work: matches!(policy, ArchiveDocumentPolicy::Public { .. }).then_some(work),
            removed_governed,
        })
    }
}

#[derive(Default)]
pub(crate) struct SubjectArchiveDisclosure {
    work: Option<Work>,
    removed_governed: bool,
}
impl SubjectArchiveDisclosure {
    pub(crate) fn permits(
        &self,
        event: &MemoryStoreEvent,
        policy: crate::MemorySpacePrivateMaterialPolicy,
    ) -> Result<bool> {
        if !crate::archive_projection_host::archive_event_is_disclosed(
            event,
            policy,
            self.removed_governed,
        ) {
            return Ok(false);
        }
        if policy.includes_private() {
            return Ok(true);
        }
        self.permits_public_address(&event.plane, &event.record_key)
    }
    pub(super) fn removed_governed_owners(&self) -> bool {
        self.removed_governed
    }
    pub(super) fn permits_public_address(&self, plane: &str, key: &str) -> Result<bool> {
        if !crate::archive_projection_host::public_event_address_is_disclosed(
            plane,
            key,
            self.removed_governed,
        ) {
            return Ok(false);
        }
        let Some(work) = &self.work else {
            return Ok(true);
        };
        let removed: bool = work
            .db()
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM private_events WHERE namespace=?1 AND key=?2)",
            )
            .and_then(|mut q| q.query_row(params![plane, key], |r| r.get(0)))
            .map_err(sql)?;
        Ok(!removed)
    }
}

struct Graph<'a> {
    source: &'a SqliteStoreEngine,
    revision: DocumentRevision<'a>,
    scope: &'a StoreScopedProjectionScope,
    subject: &'a str,
    capacity: StoreCapacityBudget,
    retained_revisions_per_owner: usize,
    work: &'a Work,
    names: &'a [String],
}

impl Graph<'_> {
    fn read<T>(&self, read: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        match self.revision {
            DocumentRevision::Source(stamp) => self.source.read_at_stamp(stamp, read),
            DocumentRevision::MountedTarget(stamp) => {
                self.source.read_at_target_stamp(stamp, self.scope, read)
            }
        }
    }

    fn roots(
        &self,
        policy: ArchiveDocumentPolicy,
        checkpoint: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let scope = &self.scope.memory_space_id;
        let mut read = |ns: &str, prefix: Option<&str>| -> Result<bool> {
            let mut after = String::new();
            let mut count = 0;
            loop {
                let keys=self.read(|db| {
                    let limit=page_size(self.capacity);
                    if let Some(prefix) = prefix {
                        return archive_roots::json_prefix_keys(db, ns, prefix, &after, limit);
                    }
                    let query=if ns==transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE {
                        "SELECT document_key FROM bm_transcript_catalog WHERE space=?1 AND subject=?2 AND document_key>?3 AND ?4 IS NOT NULL ORDER BY document_key LIMIT ?5"
                    }else{
                        "SELECT key FROM bm_kv WHERE namespace=?4 AND key>?3
                         AND coalesce(value_json ->> '$.memory_space_id',value_json ->> '$.source.memory_space_id')=?1
                         AND coalesce(value_json ->> '$.subject_id',value_json ->> '$.source.subject_id')=?2
                         ORDER BY key LIMIT ?5"
                    };
                    let mut st=db.prepare_cached(query).map_err(sql)?;
                    let rows=st.query_map(params![scope,self.subject,after,ns,limit as i64],|r|r.get(0)).map_err(sql)?;
                    rows.collect::<rusqlite::Result<Vec<String>>>().map_err(sql)
                })?;
                if keys.is_empty() {
                    return Ok(!after.is_empty());
                }
                count += keys.len();
                if ns == "continuity_capsule" && count > bm_core::memory::MAX_CONTINUITY_CAPSULES {
                    return Err(invalid("capsule_set_over_capacity"));
                }
                for key in &keys {
                    if key.is_empty() || key.len() > self.capacity.logical_key_max_bytes {
                        return Err(invalid("invalid_root_key"));
                    }
                    self.work.add(ns, key)?;
                }
                after = keys.last().unwrap().clone();
                checkpoint()?;
            }
        };
        let mut has_visual = false;
        for ns in perception_scope::NAMESPACES {
            if self.names.iter().any(|allowed| allowed == ns) {
                has_visual |= read(ns, None)?;
            }
        }
        let include_transcript =
            matches!(policy, ArchiveDocumentPolicy::Private { .. }) || has_visual;
        let capsule_owner =
            crate::store_internal::platform::continuity_capsule_owner_prefix(scope, self.subject);
        read("continuity_capsule", Some(&capsule_owner))?;
        for (ns, key) in scoped_projection_root_addresses(self.names, self.scope)? {
            if include_transcript
                || !(ns == transcript_query::TRANSCRIPT_CATALOG_STATE_NAMESPACE
                    || ns == transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE)
            {
                self.work.add(&ns, &key)?;
            }
        }
        if include_transcript {
            let prefix = ArchiveRecallAddress::prefix(scope, self.subject, None)?;
            read(ARCHIVE_RECALL_ADDRESS_NAMESPACE, Some(&prefix))?;
            read(transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE, None)?;
        } else {
            for ns in ArchiveRecallAddress::OWNER_NAMESPACES
                .iter()
                .copied()
                .filter(|ns| !crate::is_private_snapshot_namespace(ns))
            {
                let prefix = ArchiveRecallAddress::prefix(scope, self.subject, Some(ns))?;
                read(ARCHIVE_RECALL_ADDRESS_NAMESPACE, Some(&prefix))?;
            }
        }
        if matches!(policy, ArchiveDocumentPolicy::Private { .. }) {
            use crate::store_internal::unified_transcript::{
                encode_labeled, CONVERSATION_META_NAMESPACE,
                CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            };
            let v33_prefix = format!(
                "{}__{}__",
                encode_labeled("subject", self.subject),
                encode_labeled("ms", scope),
            );
            let v33_upper = format!("{}`", &v33_prefix[..v33_prefix.len() - 1]);
            for (ns, settled_only) in [
                (CONVERSATION_META_NAMESPACE, false),
                (CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, true),
                (CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, false),
            ] {
                if !self.names.iter().any(|allowed| allowed == ns) {
                    continue;
                }
                let mut after = String::new();
                loop {
                    let keys = self.read(|db| {
                        let limit = page_size(self.capacity) as i64;
                        let lower = v33_prefix.as_str().max(after.as_str());
                        let query = if settled_only {
                            "SELECT key FROM bm_kv WHERE namespace=?1 AND key>=?2 AND key<?3 AND key<>?4
                             AND value_json ->> '$.turn_phase.phase'='settled'
                             ORDER BY key LIMIT ?5"
                        } else {
                            "SELECT key FROM bm_kv WHERE namespace=?1 AND key>=?2 AND key<?3 AND key<>?4
                             ORDER BY key LIMIT ?5"
                        };
                        let mut st = db.prepare_cached(query).map_err(sql)?;
                        let rows = st
                            .query_map(params![ns, lower, v33_upper, after, limit], |r| {
                                r.get::<_, String>(0)
                            })
                            .map_err(sql)?;
                        rows.collect::<rusqlite::Result<Vec<String>>>().map_err(sql)
                    })?;
                    if keys.is_empty() {
                        break;
                    }
                    for key in &keys {
                        if key.is_empty() || key.len() > self.capacity.logical_key_max_bytes {
                            return Err(invalid("invalid_root_key"));
                        }
                        self.work.add(ns, key)?;
                    }
                    after = keys.last().unwrap().clone();
                    checkpoint()?;
                }
            }
        }
        Ok(())
    }
    fn discover(&self, checkpoint: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        let mut cursor = 0;
        loop {
            let next = self.work.pending(cursor, page_size(self.capacity))?;
            if next.is_empty() {
                if !self.queue_next_pages()? {
                    break;
                }
                continue;
            }
            self.read(|db| {
                let budget=self.capacity.snapshot_max_bytes.min(self.capacity.export_max_bytes);
                let mut remaining=budget;
                for (id, ns, key) in &next {
                    let length=db.prepare_cached("SELECT octet_length(value_json) FROM bm_kv WHERE namespace=?1 AND key=?2")
                        .and_then(|mut q|q.query_row(params![ns,key],|row|row_get_usize(row,0)).optional()).map_err(sql)?.unwrap_or(0);
                    if length>budget{return Err(invalid("single_document_exceeds_operation_budget"))}
                    if length>remaining{break}
                    self.discover_row(db, ns, key)?;
                    remaining-=length;
                    cursor = *id;
                }
                Ok(())
            })?;
            checkpoint()?;
        }
        // A validated index can only reference unique owners belonging to that exact scope.
        // Compare its membership with the independently enumerated physical capsule roots.
        let all_capsules_indexed: bool = self
            .work
            .db()
            .query_row(
                "SELECT (SELECT count(*) FROM bm_kv WHERE namespace = ?1) =
                    (SELECT coalesce(sum(value_json ->> '$.entry_count'), 0)
                       FROM bm_kv WHERE namespace = ?2)",
                params!["continuity_capsule", ContinuityCapsuleScopeIndex::NAMESPACE],
                |row| row.get(0),
            )
            .map_err(sql)?;
        if !all_capsules_indexed {
            return Err(invalid("capsule_missing_from_scope_index"));
        }
        Ok(())
    }
    fn discover_row(&self, db: &Connection, ns: &str, key: &str) -> Result<()> {
        let get = |n: &str, k: &str| cell::json(db, n, k, self.capacity.snapshot_max_bytes, STAGE);
        let Some(value) = get(ns, key)? else {
            return if ns == CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE {
                Err(invalid("missing_transcript_page"))
            } else {
                Ok(())
            };
        };
        schema::admit_store_json_document(ns, key, &value, STAGE)?;
        if crate::store_internal::engine::json_document_is_protected_owner(ns, &value)? {
            self.work
                .db()
                .prepare_cached("INSERT INTO omitted VALUES(?1,?2)")
                .and_then(|mut stmt| stmt.execute(params![ns, key]))
                .map_err(sql)?;
        }
        let has_visual_dependency = match ns {
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
                value
                    .get("perception_source_uses")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                    || value
                        .get("external_content_manifest")
                        .is_some_and(Value::is_object)
            }
            schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => value
                .pointer("/governed_content/perception_sources")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty()),
            _ => false,
        };
        if has_visual_dependency {
            self.work
                .db()
                .prepare_cached("INSERT OR IGNORE INTO visual_members VALUES(?1,?2)")
                .and_then(|mut s| s.execute(params![ns, key]))
                .map_err(sql)?;
            for (n, k) in
                crate::store_internal::perception::perception_transaction_dependency_addresses(
                    ns, &value,
                )?
            {
                if matches!(
                    n.as_str(),
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        | schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE
                        | schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE
                ) && get(&n, &k)?.is_some()
                {
                    self.work
                        .db()
                        .prepare_cached("INSERT OR IGNORE INTO visual_members VALUES(?1,?2)")
                        .and_then(|mut s| s.execute(params![n, k]))
                        .map_err(sql)?;
                }
            }
        }
        if transaction::is_recall_manifest(ns) {
            transaction::validate_typed_recall_manifest_closure(
                ns,
                key,
                &value,
                self.scope,
                get,
                |n, k| cell::blob(db, n, k, self.capacity.blob_max_bytes, STAGE),
            )?;
        }
        if ns == CONVERSATION_RECALL_MANIFEST_NAMESPACE {
            let head = decode_typed_recall_index::<ConversationRecallManifest>(key, value.clone())?;
            self.work
                .db()
                .execute(
                    "INSERT INTO page_ranges(head_key,next_page,end_page) VALUES(?1,0,?2)",
                    params![
                        key,
                        i64::try_from(head.page_count)
                            .map_err(|_| invalid("page_count_overflow"))?
                    ],
                )
                .map_err(sql)?;
        } else {
            let single = BTreeMap::from([((ns.to_owned(), key.to_owned()), value.clone())]);
            for (next_ns, next_key) in scoped_projection_dependency_addresses(
                &single,
                self.names,
                self.scope,
                self.capacity.kv_max_entries,
            )? {
                self.work.add(&next_ns, &next_key)?;
            }
        }
        self.work.put(ns, key, &value)
    }
    fn queue_next_pages(&self) -> Result<bool> {
        let range: Option<(i64, String, i64, i64)> = self
            .work
            .db()
            .query_row(
                "SELECT id,head_key,next_page,end_page FROM page_ranges ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(sql)?;
        let Some((id, key, start, end)) = range else {
            return Ok(false);
        };
        let value = self
            .work
            .get(CONVERSATION_RECALL_MANIFEST_NAMESPACE, &key, self.capacity)?
            .ok_or_else(|| invalid("range_head_missing"))?;
        let head: ConversationRecallManifest = decode(value)?;
        let stop = end.min(start.saturating_add(page_size(self.capacity) as i64));
        for page in start..stop {
            let address = ConversationTranscriptPageIndex::build(
                1,
                &head.memory_space_id,
                &head.mounted_subject_id,
                &head.channel_id,
                &head.conversation_id,
                &format!("{page:020}"),
                std::iter::empty(),
            )?
            .physical_key;
            self.work
                .add(CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE, &address)?;
        }
        if stop == end {
            self.work
                .db()
                .execute("DELETE FROM page_ranges WHERE id=?1", [id])
        } else {
            self.work.db().execute(
                "UPDATE page_ranges SET next_page=?2 WHERE id=?1",
                params![id, stop],
            )
        }
        .map_err(sql)?;
        Ok(true)
    }
}
