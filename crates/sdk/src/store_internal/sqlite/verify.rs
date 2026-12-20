//! Explicit, read-only maintenance. SQLite streams physical integrity results;
//! row-id windows bound cursor work and individual payload allocations.
use super::*;
use crate::store_internal::error::{SqliteVerificationFinding, SqliteVerificationReport};
use crate::store_internal::schema::{
    admit_store_json_document, classify_store_blob_address, StoreAddressAdmission,
};
use crate::store_internal::snapshot::StoreSnapshot;

const STAGE: &str = "sqlite_store_verify";
const WINDOW: i64 = 128;

pub(crate) fn run(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    governed: &bm_core::budget::GovernedStateRuntimeBudget,
    check_closures: impl FnOnce(&StoreSnapshot, StoreCapacityBudget) -> Result<()>,
) -> Result<SqliteVerificationReport> {
    let path = config
        .data_path
        .as_ref()
        .ok_or_else(|| Error::config_code(STAGE, "missing_store_path"))?;
    let _lease = maintenance::Lease::shared(path, config.lock_timeout)?;
    let identity =
        sqlite_file_identity(path)?.ok_or_else(|| Error::config_code(STAGE, "missing_store"))?;
    validate_sqlite_sidecar_absence(path)?;
    validate_store_format(&checked_header(path, &identity)?)?;
    let mut db = Connection::open_with_flags(
        &identity.canonical_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io)?;
    let tx = db.transaction().map_err(io)?;
    require_sqlite_file_identity(path, &identity)?;
    inspect(&tx, config, capacity, governed, check_closures)
}

pub(in crate::store_internal) fn inspect(
    tx: &Connection,
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    governed: &bm_core::budget::GovernedStateRuntimeBudget,
    check_closures: impl FnOnce(&StoreSnapshot, StoreCapacityBudget) -> Result<()>,
) -> Result<SqliteVerificationReport> {
    let mut report = SqliteVerificationReport::default();
    if validate_sqlite_schema_inventory(&tx).is_err() {
        finding(&mut report, "sqlite_schema_inventory", None, None, false);
        return Ok(report);
    }
    let physical = tx.query_row("PRAGMA main.integrity_check(1)", [], |row| {
        row.get::<_, String>(0)
    });
    match physical {
        Ok(result) if result == "ok" => report.physical_complete = true,
        Ok(_) | Err(_) => {
            finding(&mut report, "sqlite_physical_integrity", None, None, false);
            return Ok(report);
        }
    }
    let manifest = match read_store_manifest(&tx, Some(config.profile)) {
        Ok(Some(m)) => m,
        _ => {
            finding(&mut report, "sqlite_store_schema", None, None, false);
            return Ok(report);
        }
    };
    if !archive_publication::verify_inventory(tx).map_err(io)? {
        finding(&mut report, "sqlite_archive_publication", None, None, false);
        return Ok(report);
    }
    let root = store_root::read(&tx).ok();
    let authority = tx
        .query_row("SELECT physical_store_id FROM bm_schema", [], |r| {
            r.get::<_, [u8; 16]>(0)
        })
        .ok();
    if root.as_ref().map(|r| r.id) != authority || !store_root::valid_location(&tx).unwrap_or(false)
    {
        finding(&mut report, "sqlite_store_identity", None, None, false);
    }
    if root.is_none() {
        finding(&mut report, "sqlite_store_root", None, None, false);
    }
    // Avoid retaining a whole operation's worth of decoded rows just to
    // abandon it when a large archive crosses the limit. An independently
    // checked row proves the root's count hint, including on a damaged root.
    let max_rows = i64::try_from(capacity.kv_max_entries).unwrap_or(i64::MAX);
    let already_large = root
        .as_ref()
        .is_some_and(|r| r.json_rows > capacity.kv_max_entries)
        && tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bm_kv LIMIT 1 OFFSET ?1)",
                [max_rows],
                |r| r.get::<_, bool>(0),
            )
            .map_err(io)?;
    let mut closure =
        (!already_large).then(|| StoreSnapshot::new(manifest, Vec::new(), Vec::new(), Vec::new()));
    let mut budget_used = 0usize;
    let mut closure_rows = 0usize;
    let mut cells_bounded = true;
    for lane in [Lane::Json, Lane::Blob, Lane::Event] {
        let mut cursor = None;
        let mut stmt = tx.prepare(lane.select()).map_err(io)?;
        loop {
            let mut rows = stmt
                .query(params![
                    cursor,
                    WINDOW,
                    capacity.logical_namespace_max_bytes as i64,
                    capacity.logical_key_max_bytes as i64,
                    capacity.snapshot_max_bytes as i64
                ])
                .map_err(io)?;
            let mut n = 0;
            while let Some(row) = rows.next().map_err(io)? {
                let rowid: i64 = row.get(0).map_err(io)?;
                cursor = Some(rowid);
                n += 1;
                let bytes = row_get_usize(row, 3).map_err(io)?;
                let ns: Option<String> = row.get(1).map_err(io)?;
                let key: Option<String> = row.get(2).map_err(io)?;
                match lane {
                    Lane::Json => report.checked_json += 1,
                    Lane::Blob => {
                        report.checked_blobs += 1;
                        report.accounted_blob_bytes =
                            report.accounted_blob_bytes.saturating_add(bytes as u64);
                    }
                    Lane::Event => report.checked_events += 1,
                }
                let (Some(ns), Some(key)) = (ns, key) else {
                    cells_bounded = false;
                    finding(
                        &mut report,
                        "sqlite_address_budget",
                        None,
                        Some(rowid),
                        false,
                    );
                    continue;
                };
                if bytes > capacity.snapshot_max_bytes {
                    cells_bounded = false;
                    finding(
                        &mut report,
                        "sqlite_record_budget",
                        Some(&ns),
                        Some(rowid),
                        false,
                    );
                    continue;
                }
                // Opaque state filesystem blobs have no cross-document edges.
                // Validate each cell below without retaining unrelated payloads.
                if !matches!(lane, Lane::Event) && !(matches!(lane, Lane::Blob) && ns == "state_fs")
                {
                    closure_rows = closure_rows.saturating_add(1);
                    budget_used = budget_used
                        .saturating_add(bytes)
                        .saturating_add(key.len())
                        .saturating_add(ns.len());
                    if budget_used > capacity.snapshot_max_bytes
                        || closure_rows > capacity.kv_max_entries
                    {
                        closure = None;
                    }
                }
                if let Err(err) = admit(lane, row, &ns, &key, &mut closure) {
                    let derived = matches!(lane, Lane::Json)
                        && super::super::transcript_query::transcript_query_namespace_is_derived(
                            &ns,
                        );
                    finding(&mut report, err.stage(), Some(&ns), Some(rowid), derived);
                }
            }
            if n < WINDOW {
                break;
            }
        }
    }
    if let Some(r) = root {
        if (
            r.json_rows as u64,
            r.blob_rows as u64,
            r.blob_bytes as u64,
            r.event_rows as u64,
        ) != (
            report.checked_json,
            report.checked_blobs,
            report.accounted_blob_bytes,
            report.checked_events,
        ) {
            finding(&mut report, "sqlite_root_counts", None, None, false);
        }
    }
    // The native checker reads one record at a time. It may use that fast
    // path only after every physical record fits the operation's ceiling.
    if !cells_bounded {
        return Ok(report);
    }
    if let Err(error) = verify_authority_pages(tx, capacity.snapshot_max_bytes, &mut report) {
        if matches!(error, Error::Storage { .. } | Error::Io { .. }) {
            return Err(error);
        }
        finding(
            &mut report,
            super::super::platform::transcript_page::STAGE,
            Some(super::super::recall_index::CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE),
            None,
            false,
        );
    }
    if let Err(e) = transcript_index::verify(tx) {
        let namespace = match e.stage() {
            transcript_index::STAGE => {
                Some(crate::store_internal::transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE)
            }
            crate::store_internal::message_index::STAGE => {
                Some(crate::store_internal::message_index::NAMESPACE)
            }
            _ => None,
        };
        finding(&mut report, e.stage(), namespace, None, namespace.is_some());
    }
    verify_mutation_operation_pairs(tx, capacity.snapshot_max_bytes, &mut report)?;
    if let Some(image) = closure {
        match check_closures(&image, capacity) {
            Ok(()) => {
                report.logical_complete = true;
                return Ok(report);
            }
            // Snapshot validation stops at the first fault. A bad derived
            // index can mask an independent loss of authority. Release the
            // image before collecting row-level findings on the same read.
            Err(e) => finding(&mut report, e.stage(), None, None, false),
        }
    }
    report.logical_complete = super::verify_stream::inspect(tx, capacity, governed, &mut report)?;
    Ok(report)
}

fn verify_authority_pages(
    tx: &Connection,
    record_bytes: usize,
    report: &mut SqliteVerificationReport,
) -> Result<()> {
    use crate::store_internal::platform::transcript_page;
    use crate::store_internal::recall_index::{
        decode_typed_recall_index, ConversationRecallManifest, TypedRecallIndex,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    };
    use crate::store_internal::transcript_query::{
        catalog_head_key, keyring_key, CatalogAccumulator, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
    };
    use bm_core::memory::ConversationKey;

    let count = |ns| -> Result<u64> {
        let n: i64 = tx
            .query_row("SELECT count(*) FROM bm_kv WHERE namespace=?1", [ns], |r| {
                r.get(0)
            })
            .map_err(io)?;
        u64::try_from(n).map_err(|_| Error::config_code(STAGE, "invalid_row_count"))
    };
    let total_pages = count(CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE)?;
    let total_turns = {
        let n: i64 = tx
            .query_row(
                "SELECT count(*) FROM bm_kv WHERE namespace='conversation_transcript_turn' AND json_extract(value_json,'$.turn_phase.phase')='settled'",
                [],
                |r| r.get(0),
            )
            .map_err(io)?;
        u64::try_from(n).map_err(|_| Error::config_code(STAGE, "invalid_row_count"))?
    };
    let mut checked_pages = 0_u64;
    let mut checked_turns = 0_u64;
    let mut query = tx
        .prepare("SELECT key,value_json FROM bm_kv WHERE namespace=?1 ORDER BY key")
        .map_err(io)?;
    let mut owners = query
        .query([ConversationRecallManifest::NAMESPACE])
        .map_err(io)?;
    while let Some(row) = owners.next().map_err(io)? {
        let key: String = row.get(0).map_err(io)?;
        let raw = row
            .get_ref(1)
            .map_err(io)?
            .as_str()
            .map_err(|e| Error::storage(STAGE, e))?;
        let value = serde_json::from_str(raw)
            .map_err(|_| Error::config_code(STAGE, "invalid_conversation_head"))?;
        let head = decode_typed_recall_index::<ConversationRecallManifest>(&key, value)?;
        if head.page_count > total_pages - checked_pages
            || head.turn_count > total_turns - checked_turns
        {
            return Err(Error::config_code(
                transcript_page::STAGE,
                "missing_authoritative_rows",
            ));
        }
        let owner = ConversationKey::new(
            &head.memory_space_id,
            &head.channel_id,
            &head.conversation_id,
        )?;
        let mut catalog = CatalogAccumulator::default();
        for page in 0..head.page_count {
            transcript_page::visit_headers(
                &head,
                &owner,
                &head.mounted_subject_id,
                page,
                |namespace, address| cell::json(tx, namespace, address, record_bytes, STAGE),
                |header| catalog.observe_header(&header),
            )?;
        }
        let key = catalog_head_key(&owner, &head.mounted_subject_id);
        let stored = cell::json(
            tx,
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &key,
            record_bytes,
            STAGE,
        )?
        .and_then(|value| {
            serde_json::from_value::<bm_core::memory::ConversationCatalogHead>(value).ok()
        });
        let matches = match stored {
            Some(stored) if stored.validate().is_ok() => {
                let mut expected = catalog.finish(&head, stored.content_generation)?;
                expected.disclosed_revision = stored.disclosed_revision;
                expected == stored
            }
            _ => false,
        };
        if !matches {
            finding(
                report,
                transcript_index::STAGE,
                Some(TRANSCRIPT_CATALOG_HEAD_NAMESPACE),
                None,
                true,
            );
        }
        let has_key: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace=?1 AND key=?2)",
                params![
                    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                    keyring_key(&head.memory_space_id)
                ],
                |r| r.get(0),
            )
            .map_err(io)?;
        if !has_key {
            finding(
                report,
                transcript_index::STAGE,
                Some(TRANSCRIPT_QUERY_KEYRING_NAMESPACE),
                None,
                true,
            );
        }
        checked_pages += head.page_count;
        checked_turns += head.turn_count;
    }
    // Distinct canonical heads + unique page numbers + unique contiguous
    // sequences establish injectivity. Equality then rules out extra rows.
    if checked_pages != total_pages || checked_turns != total_turns {
        return Err(Error::config_code(
            transcript_page::STAGE,
            "orphan_authoritative_rows",
        ));
    }
    Ok(())
}

fn verify_mutation_operation_pairs(
    tx: &Connection,
    record_bytes: usize,
    report: &mut SqliteVerificationReport,
) -> Result<()> {
    const REPAIR_STAGE: &str = "memory_write_transaction_repair_required";
    use bm_core::memory::{
        MemoryMutationAuditRecord, MemoryMutationReceipt, MEMORY_MUTATION_AUDIT_NAMESPACE,
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
    };

    let mut receipt_stmt = tx
        .prepare("SELECT rowid, key, value_json FROM bm_kv WHERE namespace = ?1 ORDER BY rowid")
        .map_err(io)?;
    let mut rows = receipt_stmt
        .query([MEMORY_MUTATION_RECEIPT_NAMESPACE])
        .map_err(io)?;
    while let Some(row) = rows.next().map_err(io)? {
        let rowid: i64 = row.get(0).map_err(io)?;
        let key = row
            .get_ref(1)
            .map_err(io)?
            .as_str()
            .map_err(|e| Error::storage(STAGE, e))?;
        let raw = row
            .get_ref(2)
            .map_err(io)?
            .as_str()
            .map_err(|e| Error::storage(STAGE, e))?;
        let audit_value = match cell::json(
            tx,
            MEMORY_MUTATION_AUDIT_NAMESPACE,
            key,
            record_bytes,
            REPAIR_STAGE,
        ) {
            Ok(value) => value,
            Err(error @ (Error::Storage { .. } | Error::Io { .. })) => return Err(error),
            Err(_) => None,
        };
        use crate::store_internal::schema::{
            composite_result_required_for, validate_composite_result,
            SubjectSoulDurableOperationResultV1, SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
        };
        let parsed = bm_core::compact_runtime::json::from_str::<MemoryMutationReceipt>(raw);
        let valid = if let (Ok(receipt), Some(audit)) = (parsed, audit_value) {
            let pair =
                bm_core::compact_runtime::json::from_value::<MemoryMutationAuditRecord>(audit)
                    .is_ok_and(|audit| {
                        receipt.identity.storage_key() == key
                            && receipt.validate_pair_with_audit(&audit).is_ok()
                    });
            if pair && composite_result_required_for(receipt.identity.operation_kind()) {
                match cell::json(
                    tx,
                    SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
                    key,
                    record_bytes,
                    REPAIR_STAGE,
                ) {
                    Ok(result) => result
                        .map(
                            bm_core::compact_runtime::json::from_value::<
                                SubjectSoulDurableOperationResultV1,
                            >,
                        )
                        .transpose()
                        .is_ok_and(|result| {
                            validate_composite_result(&receipt, result.as_ref()).is_ok()
                        }),
                    Err(error @ (Error::Storage { .. } | Error::Io { .. })) => return Err(error),
                    Err(_) => false,
                }
            } else {
                pair
            }
        } else {
            false
        };
        if !valid {
            finding(
                report,
                REPAIR_STAGE,
                Some(MEMORY_MUTATION_RECEIPT_NAMESPACE),
                Some(rowid),
                false,
            );
        }
    }

    let mut orphan_stmt = tx
        .prepare(
            "SELECT a.rowid FROM bm_kv a WHERE a.namespace = ?1 \
             AND NOT EXISTS (SELECT 1 FROM bm_kv r WHERE r.namespace = ?2 AND r.key = a.key) \
             ORDER BY a.rowid",
        )
        .map_err(io)?;
    let mut orphans = orphan_stmt
        .query(params![
            MEMORY_MUTATION_AUDIT_NAMESPACE,
            MEMORY_MUTATION_RECEIPT_NAMESPACE
        ])
        .map_err(io)?;
    while let Some(row) = orphans.next().map_err(io)? {
        let rowid: i64 = row.get(0).map_err(io)?;
        finding(
            report,
            REPAIR_STAGE,
            Some(MEMORY_MUTATION_AUDIT_NAMESPACE),
            Some(rowid),
            false,
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Lane {
    Json,
    Blob,
    Event,
}
impl Lane {
    fn select(self) -> &'static str {
        // CASE prevents oversized / corrupt cells from being copied out of
        // SQLite. rowid ranges also admit externally written nonpositive ids.
        match self {
            Self::Json=>"SELECT rowid, CASE WHEN octet_length(namespace)<=?3 THEN namespace END,CASE WHEN octet_length(key)<=?4 THEN key END,octet_length(value_json),CASE WHEN octet_length(value_json)<=?5 THEN value_json END FROM bm_kv WHERE rowid>=coalesce(?1,-9223372036854775808) AND (?1 IS NULL OR rowid>?1) ORDER BY rowid LIMIT ?2",
            Self::Blob=>"SELECT rowid, CASE WHEN octet_length(namespace)<=?3 THEN namespace END,CASE WHEN octet_length(key)<=?4 THEN key END,octet_length(value_blob),CASE WHEN octet_length(value_blob)<=?5 THEN value_blob END FROM bm_blob WHERE rowid>=coalesce(?1,-9223372036854775808) AND (?1 IS NULL OR rowid>?1) ORDER BY rowid LIMIT ?2",
            Self::Event=>"SELECT sequence,CASE WHEN ?3>=0 THEN 'event_log' END,CASE WHEN octet_length(event_id)<=?4 THEN event_id END,octet_length(event_json),CASE WHEN octet_length(event_json)<=?5 THEN event_json END FROM bm_event_log WHERE sequence>=coalesce(?1,-9223372036854775808) AND (?1 IS NULL OR sequence>?1) ORDER BY sequence LIMIT ?2",
        }
    }
}
fn admit(
    lane: Lane,
    row: &rusqlite::Row<'_>,
    namespace: &str,
    key: &str,
    closure: &mut Option<StoreSnapshot>,
) -> Result<()> {
    let raw = row.get_ref(4).map_err(io)?;
    match lane {
        Lane::Json => {
            let v: Value =
                serde_json::from_str(raw.as_str().map_err(|e| Error::storage(STAGE, e))?)
                    .map_err(|_| Error::config_code("sqlite_governed_json", "invalid_json"))?;
            admit_store_json_document(namespace, key, &v, STAGE)?;
            if let Some(image) = closure {
                image.json_docs.push(StoreSnapshotJsonDoc {
                    namespace: namespace.into(),
                    key: key.into(),
                    value: v,
                });
            }
        }
        Lane::Blob => {
            let bytes = raw.as_blob().map_err(|e| Error::storage(STAGE, e))?;
            if !matches!(
                classify_store_blob_address(namespace, key, Some(bytes))?,
                StoreAddressAdmission::Active(_)
            ) {
                return Err(Error::config_code("sqlite_governed_blob", "unknown_blob"));
            }
            if let Some(image) = closure.as_mut().filter(|_| namespace != "state_fs") {
                image.blobs.push(StoreSnapshotBlob {
                    namespace: namespace.into(),
                    key: key.into(),
                    value: bytes.to_vec(),
                });
            }
        }
        Lane::Event => {
            let event = decode_current_event(
                raw.as_str().map_err(|e| Error::storage(STAGE, e))?,
                "sqlite_governed_event",
            )?;
            if event.event_id != key {
                return Err(Error::config_code(
                    "sqlite_governed_event",
                    "event_id_mismatch",
                ));
            }
            // The storage UNIQUE index and integrity_check establish global
            // event-id uniqueness. All other event invariants are checked here.
        }
    }
    Ok(())
}
pub(super) fn finding(
    report: &mut SqliteVerificationReport,
    stage: &'static str,
    ns: Option<&str>,
    row: Option<i64>,
    derived: bool,
) {
    if report.findings.len() < 64 {
        // Only registered namespace names are safe to disclose. A corrupt
        // address may otherwise smuggle arbitrary application content here.
        let namespace = ns.and_then(|name| {
            super::super::schema::store_json_namespaces()
                .chain(super::super::schema::store_blob_namespaces())
                .chain(std::iter::once("event_log"))
                .find(|allowed| *allowed == name)
        });
        report.findings.push(SqliteVerificationFinding {
            stage,
            namespace: namespace.map(str::to_owned),
            row_id: row,
            derived_index: derived,
        });
    } else {
        report.omitted_findings += 1;
    }
}
fn io(e: rusqlite::Error) -> Error {
    Error::storage(STAGE, e)
}
