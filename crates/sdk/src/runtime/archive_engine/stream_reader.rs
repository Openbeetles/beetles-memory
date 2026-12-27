//! Framed `BMSCOPE\x02` streaming reader extracted from `stream_import.rs`.

use std::fs::File;
use std::io::BufReader;
use std::ops::ControlFlow;
use std::path::Path;

use bm_core::{Error, Result};

use crate::ops::{MemoryArchiveScope, MemorySpacePrivateMaterialPolicy};
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::MemoryStoreEvent;

use super::disclosure::{event_matches_archive_scope, ArchiveEventDisclosure};
use super::stream_export::page_budget;
use super::types::{ArchiveDataRow, CleanArchiveStreamReport, ARCHIVE_STREAM_STAGE};
use super::wire;

pub(super) fn check_progress(
    cb: &mut impl FnMut(u64) -> ControlFlow<()>,
    events: u64,
) -> Result<()> {
    if cb(events).is_break() {
        return Err(Error::config_code(ARCHIVE_STREAM_STAGE, "cancelled"));
    }
    Ok(())
}

pub(super) struct GovernedStreamReader {
    decoder: wire::Decoder<BufReader<File>>,
    pub scope: MemoryArchiveScope,
    pub policy: MemorySpacePrivateMaterialPolicy,
    pub document_media: Option<bool>,
}

impl GovernedStreamReader {
    pub(super) fn open(
        path: &Path,
        scope: &MemoryArchiveScope,
        policy: MemorySpacePrivateMaterialPolicy,
        limit: usize,
    ) -> Result<Self> {
        let file = File::open(path).map_err(|e| Error::io(ARCHIVE_STREAM_STAGE, e))?;
        let mut decoder = wire::Decoder::new(BufReader::new(file))?;
        let control = decoder.control(limit)?;
        scope.validate_exact_identity(&control.root.scope)?;
        if control.root.private_material_policy != policy {
            return Err(Error::config_code(
                ARCHIVE_STREAM_STAGE,
                "invalid_stream_control",
            ));
        }
        if !control.snapshot.events.is_empty()
            || !control.snapshot.json.is_empty()
            || !control.snapshot.blobs.is_empty()
        {
            return Err(Error::config_code(
                ARCHIVE_STREAM_STAGE,
                "stream_control_contains_records",
            ));
        }
        let document_media = if matches!(scope, MemoryArchiveScope::Subject { .. }) {
            let visual = decoder.document_policy()?;
            if visual && !policy.includes_private() {
                return Err(Error::config_code(
                    ARCHIVE_STREAM_STAGE,
                    "visual_media_requires_private_scope",
                ));
            }
            Some(visual)
        } else {
            None
        };
        Ok(Self {
            decoder,
            scope: scope.clone(),
            policy,
            document_media,
        })
    }

    pub(super) fn next_document(
        &mut self,
        limit: usize,
    ) -> Result<Option<(ArchiveDataRow, usize)>> {
        match self.document_media {
            Some(visual) => {
                self.decoder
                    .next_document(visual, self.policy.includes_private(), limit)
            }
            None => Ok(None),
        }
    }

    fn next_event(&mut self, limit: usize) -> Result<Option<(MemoryStoreEvent, usize)>> {
        let Some(bytes) = self.decoder.next_event(limit)? else {
            return Ok(None);
        };
        let ev: MemoryStoreEvent = serde_json::from_slice(&bytes)
            .map_err(|e| Error::config(ARCHIVE_STREAM_STAGE, e.to_string()))?;
        ev.validate_current_schema(ARCHIVE_STREAM_STAGE)?;
        if !event_matches_archive_scope(&ev, &self.scope)
            || !ArchiveEventDisclosure::default().permits(&ev, self.policy)
        {
            return Err(Error::config_code(
                ARCHIVE_STREAM_STAGE,
                "event_outside_disclosure",
            ));
        }
        Ok(Some((ev, bytes.len())))
    }

    pub(super) fn visit_events(
        &mut self,
        capacity: StoreCapacityBudget,
        mut append: impl FnMut(Vec<MemoryStoreEvent>) -> Result<()>,
        on_progress: &mut impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<CleanArchiveStreamReport> {
        let mut pending = Vec::new();
        let mut batch_bytes = 0usize;
        let mut received = 0u64;
        let byte_limit = page_budget(capacity);
        let event_limit = 128.min(capacity.event_log_max_items.max(1));
        let row_limit = capacity.snapshot_max_bytes.min(capacity.import_max_bytes);
        check_progress(on_progress, 0)?;
        while let Some((ev, len)) = self.next_event(row_limit)? {
            if !pending.is_empty()
                && (pending.len() >= event_limit || len > byte_limit.saturating_sub(batch_bytes))
            {
                append(std::mem::take(&mut pending))?;
                check_progress(on_progress, received)?;
                batch_bytes = 0;
            }
            batch_bytes = batch_bytes.saturating_add(len);
            pending.push(ev);
            received = received.saturating_add(1);
        }
        if !pending.is_empty() {
            append(pending)?;
        }
        check_progress(on_progress, received)?;
        Ok(self.decoder.report())
    }
}
