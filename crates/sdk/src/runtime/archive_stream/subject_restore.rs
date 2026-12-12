use super::*;
use crate::store_internal::{ArchiveDataRow, ArchiveDocumentPolicy, StoreScopedProjectionScope};

pub(super) struct SubjectCandidate {
    pub platform: StorePlatform,
    pub report: MemorySpaceArchiveStreamReport,
    pub counts: (u64, u64),
    policy: ArchiveDocumentPolicy,
}

pub(super) fn verify(platform: &StorePlatform) -> Result<()> {
    let check = StorePlatform::verify_sqlite(platform.config())?;
    if check.is_valid() {
        return Ok(());
    }
    if let Some(finding) = check.findings.first() {
        return Err(Error::config(
            STAGE,
            format!(
                "restored_database_failed_verification: {} in {} (row {:?})",
                finding.stage,
                finding.namespace.as_deref().unwrap_or("store"),
                finding.row_id,
            ),
        ));
    }
    Err(Error::config_code(
        STAGE,
        "restored_database_failed_verification",
    ))
}

pub(super) enum Destination {
    Mounted,
    NewStore,
}

pub(super) fn load(
    platform: &StorePlatform,
    source: &mut reader::GovernedHistory,
    staging: &staging::Staging,
    destination: Destination,
    capacity: StoreCapacityBudget,
    on_progress: &mut impl FnMut(u64) -> ControlFlow<()>,
) -> Result<SubjectCandidate> {
    let visual = source
        .document_media
        .ok_or_else(|| Error::config_code(STAGE, "subject_documents_required"))?;
    let retain = platform
        .current_runtime_budget(bm_core::util::current_unix_secs())
        .governed_state_budget
        .max_retained_long_term_revisions_per_owner;
    let policy = ArchiveDocumentPolicy::new(source.policy, visual, retain)?;
    let mut config = platform.config().clone();
    config.data_path = Some(staging.payload());
    let target = StorePlatform::open(config)?;
    if matches!(destination, Destination::NewStore) {
        target.initialize_restored_authority(platform)?;
    }
    let mut batch = DocumentBatch::new(capacity);
    let mut counts = (0, 0);
    while let Some((row, bytes)) =
        source.next_document(capacity.snapshot_max_bytes.min(capacity.import_max_bytes))?
    {
        match &row {
            ArchiveDataRow::Json(_) => counts.0 += 1,
            ArchiveDataRow::Blob(_) => counts.1 += 1,
        }
        if batch.full(bytes) {
            target.append_archive_documents(&source.scope, batch.take())?;
            progress(on_progress, 0)?;
        }
        batch.push(row, bytes);
    }
    target.append_archive_documents(&source.scope, batch.take())?;
    let report = source.visit_events(
        capacity,
        |events| target.append_restored_events(events),
        on_progress,
    )?;
    target.finish_archive_documents(
        &source.scope,
        policy,
        staging.workspace(),
        counts.0,
        counts.1,
    )?;
    verify(&target)?;
    Ok(SubjectCandidate {
        platform: target,
        counts,
        policy,
        report,
    })
}

struct DocumentBatch {
    rows: Vec<ArchiveDataRow>,
    bytes: usize,
    max_bytes: usize,
    max_rows: usize,
}
impl DocumentBatch {
    fn new(capacity: StoreCapacityBudget) -> Self {
        Self {
            rows: Vec::new(),
            bytes: 0,
            max_bytes: page_budget(capacity),
            max_rows: capacity.kv_max_entries.min(128),
        }
    }
    fn full(&self, bytes: usize) -> bool {
        !self.rows.is_empty()
            && (self.rows.len() >= self.max_rows
                || bytes > self.max_bytes.saturating_sub(self.bytes))
    }
    fn take(&mut self) -> Vec<ArchiveDataRow> {
        self.bytes = 0;
        std::mem::take(&mut self.rows)
    }
    fn push(&mut self, row: ArchiveDataRow, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.rows.push(row);
    }
}

impl SubjectCandidate {
    pub(super) fn stage(
        &self,
        target: &StorePlatform,
        scope: &StoreScopedProjectionScope,
        stamp: ([u8; 16], u64),
        staged: i64,
        staging: &staging::Staging,
        capacity: StoreCapacityBudget,
        on_progress: &mut impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<(u64, u64)> {
        let native = target.sqlite_archive_source()?;
        let source = self.platform.sqlite_archive_source()?;
        let source_stamp = source.archive_stamp()?;
        let submit = |rows| {
            let report = target.current_runtime_budget(bm_core::util::current_unix_secs());
            let staging_bytes =
                usize::try_from(report.store_working_set.max_staging_bytes).unwrap_or(usize::MAX);
            native.stage_archive_documents(
                staged,
                scope,
                stamp,
                rows,
                &target.current_store_transaction_admission()?,
                staging_bytes,
            )
        };
        let mut batch = DocumentBatch::new(capacity);
        source.visit_subject_archive_documents(
            &source_stamp,
            scope,
            capacity,
            self.policy,
            staging.workspace(),
            &mut |row| {
                let bytes = match &row {
                    ArchiveDataRow::Json(doc) => crate::store_internal::serialized_len(doc)?,
                    ArchiveDataRow::Blob(blob) => {
                        blob.value.len() + blob.key.len() + blob.namespace.len()
                    }
                };
                if batch.full(bytes) {
                    submit(batch.take())?;
                }
                batch.push(row, bytes);
                Ok(())
            },
            &mut || progress(on_progress, self.report.events),
        )?;
        submit(batch.take())?;
        let mut after = 0;
        loop {
            let (events, cursor) = source.archive_event_page(
                &source_stamp,
                scope,
                capacity,
                after,
                page_budget(capacity),
            )?;
            native.stage_archive_events(
                staged,
                scope,
                stamp,
                &events,
                &target.current_store_transaction_admission()?,
            )?;
            progress(on_progress, self.report.events)?;
            let Some(next) = cursor else { break };
            after = next;
        }
        let (json, retained) = native.seal_archive_documents(
            staged,
            scope,
            stamp,
            self.counts,
            self.policy,
            staging.workspace(),
            || {
                progress(on_progress, self.report.events)?;
                target.current_store_transaction_admission()
            },
        )?;
        Ok((
            json,
            self.report
                .events
                .checked_add(retained)
                .ok_or_else(|| Error::config_code(STAGE, "event_count_overflow"))?,
        ))
    }
}
