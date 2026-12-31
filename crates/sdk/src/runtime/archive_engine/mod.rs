//! Clean `MemoryStorage`-backed archive projection, portable export/import, and bounded
//! `BMSCOPE\x02` WAL / SQLite `ATTACH` streaming engine.
//!
//! Zero legacy storage dependencies and zero retired audit-mirror branches.

pub(crate) mod closure_rebuild;
pub(crate) mod disclosure;
pub(crate) mod doc_scope_match;
pub(crate) mod graph_and_manifest_rebuild;
pub(crate) mod paged_staging;
pub(crate) mod portable_ops;
pub(crate) mod projection;
pub(crate) mod root_inspect;
pub(crate) mod scope_ownership;
pub(crate) mod snapshot_verify;
pub(crate) mod target_reconcile;
pub(crate) mod types;

#[cfg(all(feature = "sqlite-store", windows))]
mod private_dir_windows;
#[cfg(feature = "sqlite-store")]
mod runtime_ops;
#[cfg(feature = "sqlite-store")]
pub(crate) mod staging;
#[cfg(feature = "sqlite-store")]
mod staging_lease;
#[cfg(feature = "sqlite-store")]
pub(crate) mod stream_export;
#[cfg(feature = "sqlite-store")]
pub(crate) mod stream_import;
#[cfg(feature = "sqlite-store")]
pub(crate) mod stream_reader;
#[cfg(feature = "sqlite-store")]
mod volume;
#[cfg(feature = "sqlite-store")]
mod wire;

#[cfg(all(test, feature = "sqlite-store"))]
mod hardening_tests;
#[cfg(test)]
mod r_batch7_tests;
#[cfg(test)]
mod root_inspect_tests;
#[cfg(all(test, feature = "sqlite-store"))]
mod stream_tests;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub(crate) use portable_ops::{
    export_memory_space, export_memory_space_with_visual_media, import_memory_space,
};
#[cfg(feature = "sqlite-store")]
#[allow(unused_imports)]
pub(crate) use staging::reclaim_workspace_for;
#[cfg(feature = "sqlite-store")]
#[allow(unused_imports)]
pub(crate) use stream_export::export_memory_space_stream_impl;
#[cfg(feature = "sqlite-store")]
#[allow(unused_imports)]
pub(crate) use stream_import::{
    import_memory_space_stream, restore_memory_space_stream_to_new_sqlite,
};
#[cfg(feature = "sqlite-store")]
pub use types::MemorySpaceArchiveStreamReport;
#[allow(unused_imports)]
pub(crate) use types::{
    build_v37_archive_root, decode_verified_archive, encode_verified_archive,
    CleanArchiveExportReport, CleanArchiveImportReport, CleanArchiveStreamReport,
    CleanScopedArchive,
};
