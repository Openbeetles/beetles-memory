//! File-backed scoped archives with individually verified documents and events.
//! Published files contain only the selected governed projection.
use super::*;
use crate::store_internal::ArchiveDocumentPolicy;
use crate::{MemorySpacePrivateMaterialPolicy, StoreCapacityBudget};
use std::{
    fs::File,
    io::{BufReader, BufWriter},
    ops::ControlFlow,
    path::Path,
};
#[cfg(windows)]
mod private_dir_windows;
mod reader;
mod staging;
mod staging_lease;
mod subject_restore;
mod volume;
mod wire;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySpaceArchiveStreamReport {
    /// 控制封套及事件 JSON 的总字节数。分片头单独计量。
    pub payload_bytes: u64,
    pub frames: u64,
    pub events: u64,
    pub sha256: String,
}

pub(super) fn reclaim_workspace_for(path: &Path) -> Result<()> {
    staging::Staging::reclaim(path)
}

const STAGE: &str = "memory_space_archive_stream";
const EXPORT: &str = "export.memory_space";
const IMPORT: &str = "import.memory_space";

fn progress(callback: &mut impl FnMut(u64) -> ControlFlow<()>, events: u64) -> Result<()> {
    if callback(events).is_break() {
        return Err(Error::config_code(STAGE, "cancelled"));
    }
    Ok(())
}

fn page_budget(capacity: StoreCapacityBudget) -> usize {
    capacity.snapshot_max_bytes.min(4 * wire::CHUNK)
}

impl MemoryRuntime {
    /// 把当前授权范围导出到新文件。私有主体的文档与事件均分批读取。
    /// 回调接收已写出的事件数，在数据库锁外执行，返回 Break 可取消发布。
    pub fn export_memory_space_stream(
        &self,
        request: MemorySpaceExportRequest,
        destination: &Path,
        on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        self.write_scope_stream(request, destination, false, on_progress)
    }

    /// 导出私有主体范围及显式获准的视觉材料。每条材料在单次操作预算内传输。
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
        mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        let operation = if visual {
            "export.memory_space.visual_media"
        } else {
            EXPORT
        };
        self.ensure_visible(operation, self.capabilities.export)?;
        request.scope = self.ensure_runtime_archive_scope(
            operation,
            &request.scope,
            request.private_material_policy,
        )?;
        if visual {
            crate::require_visual_archive_scope(&request)?;
        }
        let platform = self.store_platform_for_memory_space(operation)?;
        let source = platform.sqlite_archive_source()?;
        let budget = self.runtime_budget();
        let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
        let store_scope = crate::store_scoped_projection_scope(&request.scope)?;
        let stamp = source.archive_stamp()?;
        let staging = staging::Staging::new(destination)?;
        let file = staging.create_archive()?;
        volume::checkpoint(staging.workspace())?;
        let output_file = volume::VolumeWriter {
            file: &file,
            directory: staging.workspace(),
            position: 0,
        };
        let mut output = wire::Encoder::new(BufWriter::with_capacity(wire::CHUNK, output_file))?;
        let snapshot = crate::StoreSnapshot::new(
            platform.scoped_archive_manifest(
                &store_scope,
                request.private_material_policy.includes_private(),
            ),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        let root = crate::governed_scope_archive_root_from_snapshot(
            &snapshot,
            request.scope.clone(),
            request.private_material_policy,
        )?;
        output.control(
            &crate::MemorySpaceArchive::from_snapshot(root, snapshot),
            capacity.export_max_bytes,
        )?;
        let disclosure = if store_scope.mounted_subject_id().is_some() {
            output.start_documents(visual)?;
            progress(&mut on_progress, 0)?;
            source.visit_subject_archive_documents(
                &stamp,
                &store_scope,
                capacity,
                ArchiveDocumentPolicy::new(
                    request.private_material_policy,
                    visual,
                    budget
                        .governed_state_budget
                        .max_retained_long_term_revisions_per_owner,
                )?,
                staging.workspace(),
                &mut |row| {
                    output.document(
                        row,
                        capacity.export_max_bytes.min(capacity.snapshot_max_bytes),
                    )
                },
                &mut || {
                    volume::checkpoint(staging.workspace())?;
                    progress(&mut on_progress, 0)
                },
            )?
        } else {
            // SharedProgram owns only local, protected RuntimeSkill records
            // and their manifest. Neither is admitted to an SDK archive.
            Default::default()
        };
        let mut after = 0;
        let mut written = 0;
        progress(&mut on_progress, 0)?;
        loop {
            let (events, next) = source.archive_event_page(
                &stamp,
                &store_scope,
                capacity,
                after,
                page_budget(capacity),
            )?;
            let previous = written;
            for event in events {
                if disclosure.permits(&event, request.private_material_policy)? {
                    let bytes = serde_json::to_vec(&event)
                        .map_err(|e| Error::config(STAGE, e.to_string()))?;
                    output.event(&bytes)?;
                    written += 1;
                }
            }
            if written != previous {
                progress(&mut on_progress, written)?;
            }
            let Some(cursor) = next else { break };
            after = cursor;
        }
        let report = output.finish()?;
        file.sync_all().map_err(|e| Error::io(STAGE, e))?;
        drop(file);
        self.ensure_visible(operation, self.capabilities.export)?;
        self.ensure_runtime_archive_scope(
            operation,
            &request.scope,
            request.private_material_policy,
        )?;
        source.publish_archive_at_stamp(&stamp, || staging.publish())?;
        self.audit(operation, true, "memory_space_stream_published");
        Ok(report)
    }

    /// 将分片归档逐批恢复到当前挂载范围的隐藏代次，每批均受事务预算约束。
    /// 在发布事务内核对读取开始时的目标代次。取消、并发修改和原文遗漏都会保留目标。
    pub fn import_memory_space_stream(
        &self,
        scope: MemoryArchiveScope,
        policy: MemorySpacePrivateMaterialPolicy,
        archive: &Path,
        mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        self.ensure_visible(IMPORT, self.capabilities.import)?;
        let scope = self.ensure_runtime_archive_scope(IMPORT, &scope, policy)?;
        let platform = self.store_platform_for_memory_space(IMPORT)?;
        let native = platform.sqlite_archive_source()?;
        let store_scope = crate::store_scoped_projection_scope(&scope)?;
        let (id, generation) = native.archive_target_stamp(&store_scope)?;
        let budget = self.runtime_budget();
        let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
        let limit = capacity.import_max_bytes.min(capacity.snapshot_max_bytes);
        let mut history = reader::GovernedHistory::open(archive, &scope, policy, limit)?;
        let private = if history.document_media.is_some() {
            let path = platform
                .config()
                .data_path()
                .ok_or_else(|| Error::config_code(STAGE, "sqlite_path_required"))?;
            let workspace = staging::Staging::beside(path)?;
            let candidate = subject_restore::load(
                platform,
                &mut history,
                &workspace,
                subject_restore::Destination::Mounted,
                capacity,
                &mut on_progress,
            )?;
            Some((candidate, workspace))
        } else {
            None
        };
        let stamp = (id, generation);
        let staged = native.begin_archive_publication(
            &store_scope,
            stamp,
            &platform.current_store_transaction_admission()?,
        )?;
        let outcome = (|| {
            let report = if let Some((candidate, workspace)) = &private {
                let (stored_json, stored_events) = candidate.stage(
                    platform,
                    &store_scope,
                    stamp,
                    staged,
                    workspace,
                    capacity,
                    &mut on_progress,
                )?;
                self.ensure_visible(IMPORT, self.capabilities.import)?;
                self.ensure_runtime_archive_scope(IMPORT, &scope, policy)?;
                native.publish_archive_documents(
                    staged,
                    &store_scope,
                    stamp,
                    (stored_json, candidate.counts.1, stored_events),
                    &platform.current_store_transaction_admission()?,
                )?;
                candidate.report.clone()
            } else {
                let report = history.visit_events(
                    capacity,
                    |events| {
                        native.stage_archive_events(
                            staged,
                            &store_scope,
                            stamp,
                            &events,
                            &platform.current_store_transaction_admission()?,
                        )
                    },
                    &mut on_progress,
                )?;
                self.ensure_visible(IMPORT, self.capabilities.import)?;
                self.ensure_runtime_archive_scope(IMPORT, &scope, policy)?;
                native.publish_shared_archive_events(
                    staged,
                    &store_scope,
                    stamp,
                    report.events,
                    policy,
                    || platform.current_store_transaction_admission(),
                )?;
                report
            };
            Ok(report)
        })();
        if outcome.is_err() {
            // A failed cleanup remains unreachable and is reclaimed by maintenance.
            if let Ok(admission) = platform.current_store_transaction_admission() {
                let _ = native.discard_archive_publication(staged, &store_scope, stamp, &admission);
            }
        }
        let report = outcome?;
        self.notify_learning_wake_sinks();
        self.audit(IMPORT, true, "memory_space_stream_restored");
        Ok(report)
    }

    /// 将归档恢复到新的 SQLite 文件。只有范围、尾部摘要、物理及逻辑校验均通过后，
    /// 目标路径才可见。回调在写事务之外运行，可取消恢复。
    pub fn restore_memory_space_stream_to_new_sqlite(
        &self,
        scope: MemoryArchiveScope,
        policy: MemorySpacePrivateMaterialPolicy,
        archive: &Path,
        destination: &Path,
        mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<MemorySpaceArchiveStreamReport> {
        self.ensure_visible(IMPORT, self.capabilities.import)?;
        let scope = self.ensure_runtime_archive_scope(IMPORT, &scope, policy)?;
        let platform = self.store_platform_for_memory_space(IMPORT)?;
        platform.sqlite_archive_source()?;
        let budget = self.runtime_budget();
        let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
        let mut source =
            reader::GovernedHistory::open(archive, &scope, policy, capacity.import_max_bytes)?;
        let staging = staging::Staging::new(destination)?;
        StorePlatform::check_archive_destination(destination)?;
        let report = if source.document_media.is_some() {
            subject_restore::load(
                platform,
                &mut source,
                &staging,
                subject_restore::Destination::NewStore,
                capacity,
                &mut on_progress,
            )?
            .report
        } else {
            let mut config = platform.config().clone();
            config.data_path = Some(staging.payload());
            let target = StorePlatform::open(config)?;
            target.initialize_restored_authority(platform)?;
            let report = source.visit_events(
                capacity,
                |events| target.append_restored_events(events),
                &mut on_progress,
            )?;
            subject_restore::verify(&target)?;
            report
        };
        staging.seal_database()?;
        self.ensure_visible(IMPORT, self.capabilities.import)?;
        self.ensure_runtime_archive_scope(IMPORT, &scope, policy)?;
        StorePlatform::check_archive_destination(destination)?;
        staging.publish()?;
        self.audit(IMPORT, true, "memory_space_stream_restored");
        Ok(report)
    }
}
