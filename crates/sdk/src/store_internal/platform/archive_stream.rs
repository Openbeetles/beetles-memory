use super::*;

impl StorePlatform {
    /// Retire one bounded batch per admitted maintenance pulse. An idle Store is read-only.
    pub(crate) fn reclaim_retired_archive_batch(&self) -> Result<bool> {
        let Some(native) = self.engine.sqlite_archive_source() else {
            return Ok(false);
        };
        native.reclaim_archive_publications(&self.current_store_transaction_admission()?)
    }

    pub(crate) fn check_archive_destination(path: &std::path::Path) -> Result<()> {
        super::super::sqlite::validate_sqlite_physical_open_preflight(path)
    }

    pub(crate) fn sqlite_archive_source(&self) -> Result<&SqliteStoreEngine> {
        self.engine.sqlite_archive_source().ok_or_else(|| {
            Error::config_code("memory_space_archive_stream", "sqlite_store_required")
        })
    }

    /// Only called on the private, newly created restore target. Event IDs,
    /// operation budget and the volume reserve are checked within each commit.
    pub(crate) fn append_restored_events(&self, events: Vec<MemoryStoreEvent>) -> Result<()> {
        let Some(first) = events.first() else {
            return Ok(());
        };
        let transaction_id = format!("archive.history/{}", first.event_id);
        let budget = self.current_runtime_budget(current_unix_secs());
        let admission = self.store_transaction_admission_for_report(&budget)?;
        let mutations = events
            .into_iter()
            .map(|event| StoreEngineMutation::AppendEvent {
                event: Box::new(event),
            })
            .collect();
        let request = StoreTransactionRequest::new(transaction_id, Vec::new(), mutations, None);
        self.engine
            .commit_transaction_admitted(&request, &admission)?;
        Ok(())
    }
}

#[cfg(not(feature = "target-esp"))]
impl StorePlatform {
    /// Append only to a newly created, unpublished archive restore target.
    pub(crate) fn append_archive_documents(
        &self,
        scope: &StoreScopedProjectionScope,
        rows: Vec<crate::store_internal::ArchiveDataRow>,
    ) -> Result<()> {
        let report = self.current_runtime_budget(current_unix_secs());
        let admission = self.store_transaction_admission_for_report(&report)?;
        let staging_bytes =
            usize::try_from(report.store_working_set.max_staging_bytes).unwrap_or(usize::MAX);
        self.sqlite_archive_source()?
            .insert_archive_rows(scope, rows, &admission, staging_bytes)
    }

    /// Reproject the private database before its file can be published.
    pub(crate) fn finish_archive_documents(
        &self,
        scope: &StoreScopedProjectionScope,
        policy: crate::store_internal::ArchiveDocumentPolicy,
        workspace: &std::path::Path,
        expected_json: u64,
        expected_blobs: u64,
    ) -> Result<()> {
        let admission = self.current_store_transaction_admission()?;
        let source = self.sqlite_archive_source()?;
        let stamp = source.verify_archive_rows(
            scope,
            policy,
            workspace,
            (expected_json, expected_blobs),
            &admission,
        )?;
        source.rebuild_private_archive_source_roots(scope, stamp, || {
            self.current_store_transaction_admission()
        })
    }
}
