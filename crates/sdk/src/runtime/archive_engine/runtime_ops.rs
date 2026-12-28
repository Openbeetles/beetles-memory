//! `MemoryRuntime` streaming archive facade methods backed by `archive_engine`.
//!
//! Enforces capability visibility, runtime scope validation, pre-publish re-checks,
//! learning wake notifications, and audit events directly over `archive_engine`.

use std::ops::ControlFlow;
use std::path::Path;

use bm_core::Result;

use crate::ops::{MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};
use crate::runtime::MemoryRuntime;

use super::stream_export::export_memory_space_stream_with_guard;
use super::stream_import::{
    import_memory_space_stream_with_guard, restore_memory_space_stream_with_guard,
};
use super::types::MemorySpaceArchiveStreamReport;

const EXPORT_OP: &str = "export.memory_space";
const EXPORT_VISUAL_OP: &str = "export.memory_space.visual_media";
const IMPORT_OP: &str = "import.memory_space";

impl MemoryRuntime {
    /// Streams the authorized scope into a new `BMSCOPE\x02` file.
    /// The progress callback runs outside database locks and returns `Break` to cancel publication.
    pub fn export_memory_space_stream(
        &self,
        request: MemorySpaceExportRequest,
        destination: &Path,
        on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        self.write_scope_stream(request, destination, false, on_progress)
    }

    /// Streams a private subject scope together with explicitly authorized visual media.
    pub fn export_memory_space_stream_with_visual_media(
        &self,
        request: MemorySpaceExportRequest,
        destination: &Path,
        on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        self.write_scope_stream(request, destination, true, on_progress)
    }

    fn write_scope_stream(
        &self,
        mut request: MemorySpaceExportRequest,
        destination: &Path,
        visual: bool,
        on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        let operation = if visual { EXPORT_VISUAL_OP } else { EXPORT_OP };
        self.ensure_visible(operation, self.capabilities.export)?;
        request.scope = self.ensure_runtime_archive_scope(
            operation,
            &request.scope,
            request.private_material_policy,
        )?;
        let scope_for_guard = request.scope.clone();
        let policy = request.private_material_policy;
        let budget = self.runtime_budget();
        let report = export_memory_space_stream_with_guard(
            &self.config.store_platform,
            request,
            destination,
            visual,
            Some(&budget),
            on_progress,
            || {
                self.ensure_visible(operation, self.capabilities.export)?;
                self.ensure_runtime_archive_scope(operation, &scope_for_guard, policy)?;
                Ok(())
            },
        )?;
        self.audit(operation, true, "memory_space_stream_published");
        Ok(report)
    }

    /// Imports a `BMSCOPE\x02` stream atomically into the mounted SQLite store via staging + ATTACH.
    pub fn import_memory_space_stream(
        &self,
        scope: MemoryArchiveScope,
        policy: MemorySpacePrivateMaterialPolicy,
        archive: &Path,
        on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        self.ensure_visible(IMPORT_OP, self.capabilities.import)?;
        let scope = self.ensure_runtime_archive_scope(IMPORT_OP, &scope, policy)?;
        let scope_for_guard = scope.clone();
        let budget = self.runtime_budget();
        let report = import_memory_space_stream_with_guard(
            &self.config.store_platform,
            scope,
            policy,
            archive,
            Some(&budget),
            on_progress,
            || {
                self.ensure_visible(IMPORT_OP, self.capabilities.import)?;
                self.ensure_runtime_archive_scope(IMPORT_OP, &scope_for_guard, policy)?;
                Ok(())
            },
        )?;
        self.notify_learning_wake_sinks();
        self.audit(IMPORT_OP, true, "memory_space_stream_restored");
        Ok(report)
    }

    /// Restores a `BMSCOPE\x02` stream into a brand-new verified SQLite file.
    pub fn restore_memory_space_stream_to_new_sqlite(
        &self,
        scope: MemoryArchiveScope,
        policy: MemorySpacePrivateMaterialPolicy,
        archive: &Path,
        destination: &Path,
        on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        self.ensure_visible(IMPORT_OP, self.capabilities.import)?;
        let scope = self.ensure_runtime_archive_scope(IMPORT_OP, &scope, policy)?;
        let scope_for_guard = scope.clone();
        let budget = self.runtime_budget();
        let report = restore_memory_space_stream_with_guard(
            &self.config.store_platform,
            scope,
            policy,
            archive,
            destination,
            Some(&budget),
            on_progress,
            || {
                self.ensure_visible(IMPORT_OP, self.capabilities.import)?;
                self.ensure_runtime_archive_scope(IMPORT_OP, &scope_for_guard, policy)?;
                Ok(())
            },
        )?;
        self.audit(IMPORT_OP, true, "memory_space_stream_restored");
        Ok(report)
    }
}
