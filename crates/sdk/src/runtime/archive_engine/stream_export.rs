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
use crate::runtime::perception_store::{scoped_visual_media_owners, PERCEPTION_MEDIA_NAMESPACE};
use crate::runtime::scoped_adapters::{current_unix_secs, ScopedStoragePlatform};
use crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;

use super::disclosure::{event_matches_archive_scope, ArchiveEventDisclosure};
use super::projection::{
    project_shared_program_archive, project_subject_archive_with_blob_fallback,
};
use super::scope_ownership::collect_scoped_json_addresses_in_snapshot;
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
        let mut snap = empty_v37_snapshot();
        let mut media_keys = Vec::<String>::new();
        let mut transcript_blob_keys = Vec::<String>::new();
        let disc = platform.storage().with_snapshot(|s| {
            if s.generation()? != source_gen {
                return Err(Error::conflict_code(
                    ARCHIVE_STREAM_STAGE,
                    "source_changed_during_archive_export",
                ));
            }
            let docs = collect_scoped_json_addresses_in_snapshot(s, &scope, true, capacity)?;
            for ((ns, k), v) in docs {
                snap.json.entry(ns).or_default().insert(k, v);
            }
            let (_, disc) = project_subject_archive_with_blob_fallback(
                &mut snap,
                Some(s),
                &scope,
                policy.includes_private(),
                visual,
                capacity,
                budget
                    .governed_state_budget
                    .max_retained_long_term_revisions_per_owner,
            )?;
            if visual {
                let flat: Vec<(&str, &str, &Value)> = snap
                    .json
                    .iter()
                    .flat_map(|(ns, m)| m.iter().map(move |(k, v)| (ns.as_str(), k.as_str(), v)))
                    .collect();
                media_keys = scoped_visual_media_owners(
                    scope.memory_space_id(),
                    scope.mounted_subject_id(),
                    &flat,
                )?
                .into_keys()
                .collect();
            }
            if policy.includes_private() {
                if let Some(items) = snap
                    .json
                    .get(crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
                {
                    transcript_blob_keys =
                        scoped_transcript_blob_owners(items)?.into_keys().collect();
                }
            }
            Ok(disc)
        })?;
        for (ns, map) in snap.json {
            for (k, v) in map {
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
        }
        // Stream blobs lazily one-by-one from the live DB so multi-MiB media never piles in RAM.
        for (ns, keys) in [
            (PERCEPTION_MEDIA_NAMESPACE, media_keys),
            (CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, transcript_blob_keys),
        ] {
            for k in keys {
                let bytes = platform.storage().with_snapshot(|s| {
                    if s.generation()? != source_gen {
                        return Err(Error::conflict_code(
                            ARCHIVE_STREAM_STAGE,
                            "source_changed_during_archive_export",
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
