//! Bounded `BMSCOPE\x02` streaming export over `MemoryStorage` + WAL read pool.
//! Streams large transcript items/indexes/pages and blobs directly without loading
//! full snapshots into RAM, and publishes under `run_sqlite_if_generation_matches`.

use std::io::BufWriter;
use std::ops::ControlFlow;
use std::path::Path;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::ops::{MemoryArchiveScope, MemorySpaceExportRequest};
use crate::runtime::perception_store::PERCEPTION_MEDIA_NAMESPACE;
use crate::runtime::scoped_adapters::{current_unix_secs, ScopedStoragePlatform};
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;

use super::disclosure::{event_matches_archive_scope, ArchiveEventDisclosure};
use super::paged_staging::{
    collect_scoped_blob_keys_from_snapshot, prepare_subject_export_work_sqlite,
    ARCHIVE_SCAN_PAGE_SIZE,
};
use super::projection::project_shared_program_archive;
use super::staging::Staging;
use super::types::{
    empty_v37_snapshot, governed_scope_archive_root_from_snapshot, require_visual_archive_scope,
    ArchiveBlobRow, ArchiveDataRow, ArchiveJsonRow, CleanArchiveStreamReport, CleanScopedArchive,
    ARCHIVE_STREAM_STAGE,
};
use super::volume;
use super::wire;

fn check_progress(cb: &mut impl FnMut(u64) -> ControlFlow<()>, events: u64) -> Result<()> {
    if cb(events).is_break() {
        return Err(Error::config_code(ARCHIVE_STREAM_STAGE, "cancelled"));
    }
    Ok(())
}

pub(crate) fn page_budget(capacity: StoreCapacityBudget) -> usize {
    capacity.snapshot_max_bytes.min(4 * wire::CHUNK)
}

pub(super) fn require_sqlite_backend(platform: &ScopedStoragePlatform) -> Result<()> {
    if platform.config().backend() != crate::storage::config::StoreBackendKind::Sqlite {
        return Err(Error::config_code(
            ARCHIVE_STREAM_STAGE,
            "sqlite_store_required",
        ));
    }
    Ok(())
}

/// Streams a governed scoped archive to a new destination file without holding DB locks
/// during disk writes or progress callbacks. Re-checks source generation before publishing.
pub(crate) fn export_memory_space_stream_impl(
    platform: &ScopedStoragePlatform,
    request: MemorySpaceExportRequest,
    destination: &Path,
    visual: bool,
    runtime_budget: Option<&RuntimeBudgetReport>,
    on_progress: impl FnMut(u64) -> ControlFlow<()>,
) -> Result<CleanArchiveStreamReport> {
    export_memory_space_stream_with_guard(
        platform,
        request,
        destination,
        visual,
        runtime_budget,
        on_progress,
        || Ok(()),
    )
}

/// Streams a governed scoped archive with an upfront SQLite check and a pre-publish
/// authorization guard executed inside the generation-locked publish window.
#[allow(clippy::too_many_arguments)]
pub(crate) fn export_memory_space_stream_with_guard(
    platform: &ScopedStoragePlatform,
    request: MemorySpaceExportRequest,
    destination: &Path,
    visual: bool,
    runtime_budget: Option<&RuntimeBudgetReport>,
    mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
    mut before_publish: impl FnMut() -> Result<()>,
) -> Result<CleanArchiveStreamReport> {
    require_sqlite_backend(platform)?;
    request.scope.validate()?;
    if visual {
        require_visual_archive_scope(&request)?;
    }
    let scope = request.scope;
    let policy = request.private_material_policy;
    let owned_budget;
    let budget = match runtime_budget {
        Some(b) => b,
        None => {
            owned_budget = platform
                .storage()
                .runtime_budget(current_unix_secs().max(1));
            &owned_budget
        }
    };
    let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
    let row_limit = capacity.export_max_bytes.min(capacity.snapshot_max_bytes);
    let source_gen = platform.storage().with_snapshot(|s| s.generation())?;

    let staging = Staging::new(destination)?;
    let file = staging.create_archive()?;
    volume::checkpoint(staging.workspace())?;
    let writer = volume::VolumeWriter {
        file: &file,
        directory: staging.workspace(),
        position: 0,
    };
    let mut encoder = wire::Encoder::new(BufWriter::with_capacity(wire::CHUNK, writer))?;

    let empty_control = empty_v37_snapshot();
    let control_root =
        governed_scope_archive_root_from_snapshot(&empty_control, scope.clone(), policy)?;
    encoder.control(
        &CleanScopedArchive {
            root: control_root,
            snapshot: empty_control,
        },
        capacity.export_max_bytes,
    )?;

    let disclosure = if matches!(scope, MemoryArchiveScope::Subject { .. }) {
        encoder.start_documents(visual)?;
        check_progress(&mut on_progress, 0)?;
        let (work, disc, emit_namespaces) = prepare_subject_export_work_sqlite(
            platform,
            &staging,
            &scope,
            policy.includes_private(),
            visual,
            source_gen,
            capacity,
            budget,
        )?;
        let (media_keys, transcript_blob_keys) = work.with_snapshot(|ws| {
            collect_scoped_blob_keys_from_snapshot(ws, &scope, visual, policy.includes_private())
        })?;
        for ns in &emit_namespaces {
            let mut after: Option<String> = None;
            loop {
                let mut page = Vec::<(String, Value)>::new();
                let mut reached_end = false;
                work.with_snapshot(|ws| {
                    let keys = ws.list_json_keys_prefix_window(
                        ns,
                        "",
                        after.as_deref(),
                        ARCHIVE_SCAN_PAGE_SIZE,
                    )?;
                    if keys.len() < ARCHIVE_SCAN_PAGE_SIZE {
                        reached_end = true;
                    }
                    if let Some(last) = keys.last() {
                        after = Some(last.clone());
                    }
                    let values = ws.get_json_batch(ns, &keys)?;
                    for k in keys {
                        if let Some(v) = values.get(&k) {
                            page.push((k, v.clone()));
                        }
                    }
                    Ok(())
                })?;
                for (k, v) in page {
                    encoder.document(
                        &ArchiveDataRow::Json(ArchiveJsonRow {
                            namespace: ns.clone(),
                            key: k,
                            value: v,
                        }),
                        row_limit,
                    )?;
                    volume::checkpoint(staging.workspace())?;
                    check_progress(&mut on_progress, 0)?;
                }
                if reached_end {
                    break;
                }
            }
        }
        drop(work);
        for (ns, keys) in [
            (PERCEPTION_MEDIA_NAMESPACE, media_keys),
            (CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, transcript_blob_keys),
        ] {
            for k in keys {
                let bytes = platform.storage().with_snapshot(|s| {
                    if s.generation()? != source_gen {
                        return Err(Error::conflict(
                            ARCHIVE_STREAM_STAGE,
                            "source changed during archive export",
                        ));
                    }
                    s.get_blob(ns, &k)
                })?;
                if let Some(value) = bytes {
                    encoder.document(
                        &ArchiveDataRow::Blob(ArchiveBlobRow {
                            namespace: ns.to_string(),
                            key: k,
                            value,
                        }),
                        row_limit,
                    )?;
                    volume::checkpoint(staging.workspace())?;
                    check_progress(&mut on_progress, 0)?;
                }
            }
        }
        disc
    } else {
        let mut empty = empty_v37_snapshot();
        let _ = project_shared_program_archive(&mut empty, &scope, policy)?;
        ArchiveEventDisclosure::default()
    };

    let mut after_seq = 0u64;
    let mut written = 0u64;
    let max_items = 128.min(capacity.event_log_max_items.max(1));
    check_progress(&mut on_progress, 0)?;
    loop {
        let (page, has_more) = platform.storage().read_sqlite_events_page(
            after_seq,
            page_budget(capacity),
            max_items,
        )?;
        let prev = written;
        for (seq, ev) in page {
            after_seq = seq;
            if event_matches_archive_scope(&ev, &scope) && disclosure.permits(&ev, policy) {
                let bytes = serde_json::to_vec(&ev)
                    .map_err(|e| Error::config(ARCHIVE_STREAM_STAGE, e.to_string()))?;
                encoder.event(&bytes)?;
                written = written.saturating_add(1);
            }
        }
        if written != prev {
            check_progress(&mut on_progress, written)?;
        }
        if !has_more {
            break;
        }
    }

    let report = encoder.finish()?;
    file.sync_all()
        .map_err(|e| Error::io(ARCHIVE_STREAM_STAGE, e))?;
    drop(file);

    platform
        .storage()
        .run_sqlite_if_generation_matches(source_gen, || {
            before_publish()?;
            staging.publish()
        })
        .map_err(|err| match err {
            Error::Conflict { message, .. } => Error::conflict(ARCHIVE_STREAM_STAGE, message),
            other => other,
        })?;
    Ok(report)
}
