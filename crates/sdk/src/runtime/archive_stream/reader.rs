use super::*;

pub(super) struct GovernedHistory {
    decoder: wire::Decoder<BufReader<File>>,
    pub(super) scope: crate::store_internal::StoreScopedProjectionScope,
    pub(super) policy: MemorySpacePrivateMaterialPolicy,
    pub(super) document_media: Option<bool>,
}

impl GovernedHistory {
    pub(super) fn open(
        file: &Path,
        scope: &MemoryArchiveScope,
        policy: MemorySpacePrivateMaterialPolicy,
        limit: usize,
    ) -> Result<Self> {
        let file = File::open(file).map_err(|error| Error::io(STAGE, error))?;
        let mut decoder = wire::Decoder::new(BufReader::new(file))?;
        let control = decoder.control(limit)?;
        scope.validate_exact_identity(&control.root().scope)?;
        if control.root().private_material_policy != policy || !control.snapshot().events.is_empty()
        {
            return Err(Error::config_code(STAGE, "invalid_stream_control"));
        }
        if !control.snapshot().json_docs.is_empty() || !control.snapshot().blobs.is_empty() {
            return Err(Error::config_code(STAGE, "stream_control_contains_records"));
        }
        let document_media = if matches!(scope, MemoryArchiveScope::Subject { .. }) {
            let visual = decoder.document_policy()?;
            if visual && !policy.includes_private() {
                return Err(Error::config_code(
                    STAGE,
                    "visual_media_requires_private_scope",
                ));
            }
            Some(visual)
        } else {
            None
        };
        Ok(Self {
            decoder,
            scope: crate::store_scoped_projection_scope(scope)?,
            policy,
            document_media,
        })
    }

    pub(super) fn next_document(
        &mut self,
        limit: usize,
    ) -> Result<Option<(crate::ArchiveDataRow, usize)>> {
        match self.document_media {
            Some(visual) => {
                self.decoder
                    .next_document(visual, self.policy.includes_private(), limit)
            }
            None => Ok(None),
        }
    }

    pub(super) fn next(&mut self, limit: usize) -> Result<Option<(MemoryStoreEvent, usize)>> {
        let Some(bytes) = self.decoder.next_event(limit)? else {
            return Ok(None);
        };
        let event: MemoryStoreEvent =
            serde_json::from_slice(&bytes).map_err(|e| Error::config(STAGE, e.to_string()))?;
        event.validate_current_schema(STAGE)?;
        if !crate::store_internal::event_matches_scoped_projection(&event, &self.scope)
            || !crate::ArchiveEventDisclosure::default().permits(&event, self.policy)
        {
            return Err(Error::config_code(STAGE, "event_outside_disclosure"));
        }
        Ok(Some((event, bytes.len())))
    }

    pub(super) fn report(&self) -> MemorySpaceArchiveStreamReport {
        self.decoder.report()
    }

    /// Authenticate the footer before delivering the last batch. Earlier batches
    /// stay invisible until the caller publishes the complete archive.
    pub(super) fn visit_events(
        &mut self,
        capacity: StoreCapacityBudget,
        mut append: impl FnMut(Vec<MemoryStoreEvent>) -> Result<()>,
        on_progress: &mut impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        let mut pending = Vec::new();
        let mut batch_bytes = 0;
        let mut received = 0;
        let byte_limit = page_budget(capacity);
        let event_limit = 128.min(capacity.event_log_max_items);
        progress(on_progress, 0)?;
        while let Some((event, length)) =
            self.next(capacity.snapshot_max_bytes.min(capacity.import_max_bytes))?
        {
            if !pending.is_empty()
                && (pending.len() >= event_limit || length > byte_limit.saturating_sub(batch_bytes))
            {
                append(std::mem::take(&mut pending))?;
                progress(on_progress, received)?;
                batch_bytes = 0;
            }
            batch_bytes += length;
            pending.push(event);
            received += 1;
        }
        append(pending)?;
        progress(on_progress, received)?;
        Ok(self.report())
    }
}
