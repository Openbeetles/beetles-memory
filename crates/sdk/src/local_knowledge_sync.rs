//! 零重依赖的受治理本地目录知识同步助手（仅通过 `MemoryRuntime` 公开 API 工作）。
//! Zero-dependency local directory knowledge sync helper layered strictly above `MemoryRuntime`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use bm_core::memory::{
    canonical_recall_evidence_group, governed_evidence_document_content_digest,
    EvidenceDocumentScope, GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind, MemoryEvidenceAuthority, MemoryPrivacyClass,
    MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNKS, MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNK_BYTES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, MemoryEvidenceDocumentListRequest, MemoryEvidenceDocumentSummary,
    MemoryLogicalEvidenceDocumentReplaceRequest, MemoryRuntime, Result,
};

const MAX_CHUNK_SPLIT_BYTES: usize = MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNK_BYTES / 2;
const MAX_PART_PERSISTED_BYTES: usize = 220 * 1024;
const MIN_TARGET_PART_BYTES: usize = 1024;
const MAX_TARGET_PART_BYTES: usize = 100 * 1024;
const MAX_SYNC_DIR_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalKnowledgeSyncConfig {
    pub root_dir: PathBuf,
    pub collection_id: String,
    #[serde(default)]
    pub scope: EvidenceDocumentScope,
    pub privacy: MemoryPrivacyClass,
    #[serde(default)]
    pub valid_from: Option<u64>,
    #[serde(default)]
    pub valid_until: Option<u64>,
    #[serde(default)]
    pub prune_missing: bool,
    pub max_file_bytes: usize,
    pub target_part_bytes: usize,
    pub max_files: usize,
}

impl LocalKnowledgeSyncConfig {
    pub fn new(root_dir: impl Into<PathBuf>, collection_id: impl Into<String>) -> Self {
        Self {
            root_dir: root_dir.into(),
            collection_id: collection_id.into(),
            scope: EvidenceDocumentScope::SubjectPrivate,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            valid_from: None,
            valid_until: None,
            prune_missing: false,
            max_file_bytes: 512 * 1024,
            target_part_bytes: 12 * 1024,
            max_files: 1_000,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalKnowledgeSyncReport {
    pub collection_id: String,
    pub scope: EvidenceDocumentScope,
    pub scanned_files: usize,
    pub created_documents: usize,
    pub updated_documents: usize,
    pub unchanged_documents: usize,
    pub pruned_documents: usize,
    pub pruned_parts: usize,
    pub skipped_symlinks: Vec<String>,
    pub skipped_outside_root: Vec<String>,
    pub skipped_unavailable: Vec<String>,
    pub retained_unverified_documents: usize,
    pub conflicted_documents: Vec<String>,
    pub truncated_files: Vec<String>,
    pub transactions_committed: usize,
}

struct ScannedKnowledgeFile {
    logical_document_id: String,
    parts: Vec<GovernedEvidenceDocumentDraft>,
}

pub fn sync_local_knowledge_directory(
    runtime: &MemoryRuntime,
    config: &LocalKnowledgeSyncConfig,
) -> Result<LocalKnowledgeSyncReport> {
    let collection_id = config.collection_id.trim();
    if collection_id.is_empty()
        || collection_id != config.collection_id
        || collection_id.len() > GovernedEvidenceDocumentDraft::MAX_COLLECTION_ID_BYTES
        || collection_id.bytes().any(|b| b.is_ascii_control())
    {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_collection_id_invalid",
        ));
    }
    if config.valid_from == Some(0) || config.valid_until == Some(0) {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_validity_window_invalid",
        ));
    }
    if let (Some(from), Some(until)) = (config.valid_from, config.valid_until) {
        if from >= until {
            return Err(Error::config(
                "local_knowledge_sync",
                "local_knowledge_sync_validity_window_invalid",
            ));
        }
    }
    if config.max_file_bytes == 0 || config.max_files == 0 {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_limits_invalid",
        ));
    }
    if config.scope == EvidenceDocumentScope::SpaceShared
        && config.privacy != MemoryPrivacyClass::PublicRuntime
    {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_space_shared_requires_public_runtime",
        ));
    }
    if !config.privacy.projection_content_allowed() {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_privacy_not_projection_visible",
        ));
    }
    let root_meta = fs::symlink_metadata(&config.root_dir)
        .map_err(|_| Error::config("local_knowledge_sync", "local_knowledge_sync_root_invalid"))?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_root_invalid",
        ));
    }
    let canonical_root = fs::canonicalize(&config.root_dir)
        .map_err(|_| Error::config("local_knowledge_sync", "local_knowledge_sync_root_invalid"))?;

    let mut report = LocalKnowledgeSyncReport {
        collection_id: collection_id.to_string(),
        scope: config.scope,
        ..LocalKnowledgeSyncReport::default()
    };
    let mut raw_files = Vec::new();
    collect_supported_files(
        &canonical_root,
        &canonical_root,
        Path::new(""),
        0,
        config,
        &mut raw_files,
        &mut report,
    )?;

    // Neither a caller-controlled collection label nor a relative path identifies a root.
    // The NUL separator cannot occur in a validated collection or in an OS path.
    let mut owner = Sha256::new();
    for component in [
        runtime.memory_space_id(),
        config.scope.as_str(),
        collection_id,
    ] {
        owner.update(component.as_bytes());
        owner.update([0]);
    }
    if config.scope == EvidenceDocumentScope::SubjectPrivate {
        owner.update(runtime.subject_id().as_bytes());
    }
    owner.update([0]);
    owner.update(canonical_root.as_os_str().as_encoded_bytes());
    let owned_prefix = format!("local:{:x}:", owner.finalize());
    let existing_by_logical =
        load_existing_collection_parts(runtime, config.scope, collection_id, &owned_prefix)?;
    let observed_at = runtime.config().clock.now_secs().max(1);
    let target_part_bytes = config
        .target_part_bytes
        .clamp(MIN_TARGET_PART_BYTES, MAX_TARGET_PART_BYTES);

    let mut scanned_logical_ids = BTreeSet::new();
    for (relative_posix, content) in raw_files {
        let logical_document_id = build_logical_document_id(&owned_prefix, &relative_posix);
        scanned_logical_ids.insert(logical_document_id.clone());
        let existing_parts = existing_by_logical.get(&logical_document_id);
        let source_revision = existing_parts
            .and_then(|parts| parts.iter().map(|part| part.source_revision).max())
            .unwrap_or(0)
            .saturating_add(1)
            .max(1);
        let scanned = build_scanned_knowledge_file(
            runtime,
            config,
            collection_id,
            relative_posix,
            logical_document_id,
            &content,
            source_revision,
            observed_at,
            target_part_bytes,
        )?;
        if parts_match_existing(existing_parts.map(Vec::as_slice), &scanned.parts, config) {
            report.unchanged_documents = report.unchanged_documents.saturating_add(1);
            continue;
        }
        runtime.refresh_runtime_resource_snapshot()?;
        if !apply_local_change(
            runtime,
            config,
            scanned,
            existing_parts.map(Vec::as_slice).unwrap_or_default(),
            &mut report,
        )? {
            continue;
        }
        if existing_parts.is_none_or(Vec::is_empty) {
            report.created_documents = report.created_documents.saturating_add(1);
        } else {
            report.updated_documents = report.updated_documents.saturating_add(1);
        }
    }

    if config.prune_missing {
        let skipped: BTreeSet<PathBuf> = report
            .skipped_symlinks
            .iter()
            .chain(&report.skipped_outside_root)
            .chain(&report.skipped_unavailable)
            .map(PathBuf::from)
            .collect();
        for (logical_document_id, parts) in existing_by_logical {
            if scanned_logical_ids.contains(&logical_document_id) || parts.is_empty() {
                continue;
            }
            // Long IDs cannot prove that a skipped subtree did not contain this file.
            let suffix = &logical_document_id[owned_prefix.len()..];
            if !skipped.is_empty()
                && suffix.strip_prefix("path:").is_none_or(|path| {
                    Path::new(path)
                        .ancestors()
                        .any(|ancestor| skipped.contains(ancestor))
                })
            {
                report.retained_unverified_documents += 1;
                continue;
            }
            runtime.refresh_runtime_resource_snapshot()?;
            if apply_local_change(
                runtime,
                config,
                ScannedKnowledgeFile {
                    logical_document_id,
                    parts: Vec::new(),
                },
                &parts,
                &mut report,
            )? {
                report.pruned_documents += 1;
            }
        }
    }

    Ok(report)
}

fn apply_local_change(
    runtime: &MemoryRuntime,
    config: &LocalKnowledgeSyncConfig,
    change: ScannedKnowledgeFile,
    previous: &[MemoryEvidenceDocumentSummary],
    report: &mut LocalKnowledgeSyncReport,
) -> Result<bool> {
    let pruning = change.parts.is_empty();
    let id = change.logical_document_id;
    let result = runtime.replace_evidence_from_snapshot(
        MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            scope: config.scope,
            collection_id: Some(config.collection_id.clone()),
            logical_document_id: id.clone(),
            parts: change.parts,
        },
        Some(previous),
    );
    match result {
        Ok(replace) => {
            report.transactions_committed += replace.transactions_committed;
            if replace.accepted {
                if pruning {
                    report.pruned_parts += replace.deleted;
                }
                return Ok(true);
            }
            if replace.failure_stage.as_deref() != Some("evidence_document_ownership") {
                return Err(Error::config(
                    "local_knowledge_sync",
                    format!(
                        "partial replacement after {} commits: {:?}",
                        replace.transactions_committed, replace.failure_stage
                    ),
                ));
            }
        }
        Err(Error::Conflict { .. }) => {}
        Err(err) => return Err(err),
    }
    report.conflicted_documents.push(id);
    Ok(false)
}

impl MemoryRuntime {
    pub fn sync_local_knowledge_directory(
        &self,
        config: &LocalKnowledgeSyncConfig,
    ) -> Result<LocalKnowledgeSyncReport> {
        sync_local_knowledge_directory(self, config)
    }
}

fn collect_supported_files(
    canonical_root: &Path,
    current_dir: &Path,
    rel_prefix: &Path,
    depth: usize,
    config: &LocalKnowledgeSyncConfig,
    out: &mut Vec<(String, String)>,
    report: &mut LocalKnowledgeSyncReport,
) -> Result<()> {
    if depth > MAX_SYNC_DIR_DEPTH {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_directory_depth_exceeded",
        ));
    }
    let mut entries = fs::read_dir(current_dir)
        .map_err(|error| Error::config("local_knowledge_sync", error.to_string()))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| Error::config("local_knowledge_sync", error.to_string()))?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let rel_path = rel_prefix.join(entry.file_name());
        let rel_posix = path_to_posix(&rel_path)?;
        let file_type = entry
            .file_type()
            .map_err(|error| Error::config("local_knowledge_sync", error.to_string()))?;
        if file_type.is_symlink() {
            report.skipped_symlinks.push(rel_posix);
            continue;
        }
        let Ok(canonical_entry) = fs::canonicalize(entry.path()) else {
            report.skipped_unavailable.push(rel_posix);
            continue;
        };
        if !canonical_entry.starts_with(canonical_root) {
            report.skipped_outside_root.push(rel_posix);
            continue;
        }
        if file_type.is_dir() {
            collect_supported_files(
                canonical_root,
                &canonical_entry,
                &rel_path,
                depth + 1,
                config,
                out,
                report,
            )?;
            continue;
        }
        if !file_type.is_file() {
            report.skipped_unavailable.push(rel_posix);
            continue;
        }
        if !is_supported_extension(&rel_path) {
            continue;
        }
        if report.scanned_files >= config.max_files {
            return Err(Error::config(
                "local_knowledge_sync",
                "local_knowledge_sync_max_files_exceeded",
            ));
        }
        report.scanned_files = report.scanned_files.saturating_add(1);
        let (text, truncated) = read_bounded_utf8_file(&canonical_entry, config.max_file_bytes)?;
        if truncated {
            report.truncated_files.push(rel_posix.clone());
        }
        if text.trim().is_empty() {
            report.skipped_unavailable.push(rel_posix);
            continue;
        }
        out.push((rel_posix, text));
    }
    Ok(())
}

fn path_to_posix(path: &Path) -> Result<String> {
    let components = path
        .components()
        .map(|component| component.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| Error::config("local_knowledge_sync", "non_utf8_relative_path"))?;
    Ok(components.join("/"))
}

fn is_supported_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "txt" | "json" | "csv"
    )
}

fn trim_incomplete_trailing_utf8(raw: &mut Vec<u8>) {
    let mut cont = 0usize;
    let mut idx = raw.len();
    while idx > 0 && cont < 3 && (raw[idx - 1] & 0xC0) == 0x80 {
        idx -= 1;
        cont += 1;
    }
    if idx == 0 {
        return;
    }
    let lead = raw[idx - 1];
    let expected = if lead < 0x80 {
        1
    } else if (0xC2..=0xDF).contains(&lead) {
        2
    } else if (0xE0..=0xEF).contains(&lead) {
        3
    } else if (0xF0..=0xF4).contains(&lead) {
        4
    } else {
        1
    };
    let tail_len = cont + 1;
    if tail_len < expected && std::str::from_utf8(&raw[idx - 1..]).is_err() {
        raw.truncate(idx - 1);
    }
}

fn read_bounded_utf8_file(path: &Path, max_file_bytes: usize) -> Result<(String, bool)> {
    let file = File::open(path)
        .map_err(|error| Error::config("local_knowledge_sync", error.to_string()))?;
    let meta = file
        .metadata()
        .map_err(|error| Error::config("local_knowledge_sync", error.to_string()))?;
    if !meta.file_type().is_file() {
        return Err(Error::config(
            "local_knowledge_sync",
            "local_knowledge_sync_non_regular_file",
        ));
    }
    let mut raw = Vec::new();
    file.take((max_file_bytes as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|error| Error::config("local_knowledge_sync", error.to_string()))?;
    let truncated = raw.len() > max_file_bytes;
    if truncated {
        raw.truncate(max_file_bytes);
        trim_incomplete_trailing_utf8(&mut raw);
    }
    Ok((String::from_utf8_lossy(&raw).into_owned(), truncated))
}

fn load_existing_collection_parts(
    runtime: &MemoryRuntime,
    scope: EvidenceDocumentScope,
    collection_id: &str,
    owned_prefix: &str,
) -> Result<BTreeMap<String, Vec<MemoryEvidenceDocumentSummary>>> {
    let mut by_logical: BTreeMap<String, Vec<MemoryEvidenceDocumentSummary>> = BTreeMap::new();
    let mut cursor = None;
    loop {
        let page = runtime.list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            scope: Some(scope),
            collection_id: Some(collection_id.to_string()),
            logical_document_id: None,
            include_expired: true,
            cursor,
            limit: 256,
        })?;
        for doc in page.documents {
            if let Some(logical_id) = &doc.logical_document_id {
                if logical_id.starts_with(owned_prefix) {
                    by_logical.entry(logical_id.clone()).or_default().push(doc);
                }
            }
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    for parts in by_logical.values_mut() {
        parts.sort_by_key(|part| (part.part_index.unwrap_or(0), part.document_id.clone()));
    }
    Ok(by_logical)
}

fn build_logical_document_id(owned_prefix: &str, relative_posix: &str) -> String {
    let candidate = format!("{owned_prefix}path:{relative_posix}");
    if candidate.len() <= GovernedEvidenceDocumentDraft::MAX_LOGICAL_DOCUMENT_ID_BYTES {
        candidate
    } else {
        format!(
            "{owned_prefix}sha256:{:x}",
            Sha256::digest(relative_posix.as_bytes())
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn build_scanned_knowledge_file(
    runtime: &MemoryRuntime,
    config: &LocalKnowledgeSyncConfig,
    collection_id: &str,
    relative_posix: String,
    logical_document_id: String,
    content: &str,
    source_revision: u64,
    observed_at: u64,
    target_part_bytes: usize,
) -> Result<ScannedKnowledgeFile> {
    let markdown = relative_posix.to_ascii_lowercase().ends_with(".md")
        || relative_posix.to_ascii_lowercase().ends_with(".markdown");
    let chunks = split_text_into_chunks(content, markdown);
    let mut part_chunks_list: Vec<Vec<String>> = Vec::new();
    let mut current_chunks = Vec::new();
    let mut current_bytes = 0usize;

    for chunk in chunks {
        let chunk_bytes = chunk.len();
        let next_bytes = current_bytes.saturating_add(chunk_bytes);
        if !current_chunks.is_empty()
            && (next_bytes > target_part_bytes
                || next_bytes.saturating_mul(2) > MAX_PART_PERSISTED_BYTES
                || current_chunks.len() >= MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNKS)
        {
            part_chunks_list.push(std::mem::take(&mut current_chunks));
            current_bytes = 0;
        }
        current_bytes = current_bytes.saturating_add(chunk_bytes);
        current_chunks.push(chunk);
    }
    if !current_chunks.is_empty() {
        part_chunks_list.push(current_chunks);
    }

    let part_count = u16::try_from(part_chunks_list.len())
        .map_err(|_| Error::config("local_knowledge_sync", "local_knowledge_sync_part_overflow"))?;
    let canonical_evidence_group =
        canonical_recall_evidence_group(&format!("local_knowledge:{logical_document_id}"));
    let mut parts = Vec::with_capacity(part_chunks_list.len());

    for (idx, chunk_texts) in part_chunks_list.into_iter().enumerate() {
        let part_index = u16::try_from(idx + 1).map_err(|_| {
            Error::config("local_knowledge_sync", "local_knowledge_sync_part_overflow")
        })?;
        let (document_id, source_locator) =
            MemoryRuntime::local_part_identity(&logical_document_id, part_index);
        let body = chunk_texts.join("\n\n");
        let chunks = chunk_texts
            .into_iter()
            .enumerate()
            .map(|(ordinal, chunk_body)| GovernedEvidenceDocumentChunk {
                identity: format!("section:{ordinal:03}"),
                ordinal: ordinal as u32,
                body: chunk_body,
            })
            .collect::<Vec<_>>();
        let content_digest = governed_evidence_document_content_digest(
            &source_locator,
            &canonical_evidence_group,
            None,
            &body,
            &chunks,
        );
        parts.push(GovernedEvidenceDocumentDraft {
            memory_space_id: runtime.memory_space_id().to_string(),
            mounted_subject_id: runtime.scoped_runtime().mounted_subject_id.clone(),
            document_id,
            scope: config.scope,
            collection_id: Some(collection_id.to_string()),
            logical_document_id: Some(logical_document_id.clone()),
            part_index: Some(part_index),
            part_count: Some(part_count),
            valid_from: config.valid_from,
            valid_until: config.valid_until,
            source_kind: GovernedEvidenceDocumentSourceKind::File,
            source_locator,
            canonical_evidence_group: canonical_evidence_group.clone(),
            evidence_family_group: None,
            source_revision,
            body,
            chunks,
            content_digest,
            authority: MemoryEvidenceAuthority::WorldObservation,
            privacy: config.privacy,
            observed_at,
        });
    }

    Ok(ScannedKnowledgeFile {
        logical_document_id,
        parts,
    })
}

fn split_text_into_chunks(text: &str, markdown: bool) -> Vec<String> {
    let mut sections = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let starts_new_section = if markdown {
            line.starts_with("# ") || line.starts_with("## ") || line.starts_with("### ")
        } else {
            line.trim().is_empty()
        };
        if starts_new_section && !current.trim().is_empty() {
            sections.push(std::mem::take(&mut current).trim().to_string());
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }
    if !current.trim().is_empty() {
        sections.push(current.trim().to_string());
    }

    let mut chunks = Vec::new();
    for section in sections {
        split_oversized_utf8_section(&section, MAX_CHUNK_SPLIT_BYTES, &mut chunks);
    }
    chunks
}

fn split_oversized_utf8_section(section: &str, max_bytes: usize, out: &mut Vec<String>) {
    let mut rest = section.trim();
    while !rest.is_empty() {
        if rest.len() <= max_bytes {
            out.push(rest.to_string());
            break;
        }
        let mut cut = max_bytes;
        while cut > 0 && !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        if let Some(newline_pos) = rest[..cut].rfind('\n') {
            if newline_pos > cut / 3 {
                cut = newline_pos;
            }
        }
        if cut == 0 {
            cut = rest
                .char_indices()
                .nth(1)
                .map_or(rest.len(), |(idx, _)| idx);
        }
        let head = rest[..cut].trim();
        if !head.is_empty() {
            out.push(head.to_string());
        }
        rest = rest[cut..].trim_start();
    }
}

fn parts_match_existing(
    existing: Option<&[MemoryEvidenceDocumentSummary]>,
    incoming: &[GovernedEvidenceDocumentDraft],
    config: &LocalKnowledgeSyncConfig,
) -> bool {
    let Some(existing) = existing else {
        return false;
    };
    if existing.len() != incoming.len() {
        return false;
    }
    existing.iter().zip(incoming.iter()).all(|(old, new)| {
        old.source_kind == new.source_kind
            && old.source_locator_digest
                == bm_core::memory::governed_evidence_source_locator_digest(&new.source_locator)
            && old.document_id == new.document_id
            && old.part_index == new.part_index
            && old.part_count == new.part_count
            && old.content_digest == new.content_digest
            && old.privacy == config.privacy
            && old.valid_from == config.valid_from
            && old.valid_until == config.valid_until
    })
}
