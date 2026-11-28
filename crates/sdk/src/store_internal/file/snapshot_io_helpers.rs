#![allow(unused_imports)]
use super::*;

pub(super) fn list_child_directory_names_bounded(
    root: &Path,
    max_entries: usize,
    stage: &'static str,
) -> Result<Vec<String>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(stage, error)),
    };
    let mut names = Vec::new();
    for entry in entries {
        if names.len() >= max_entries {
            return Err(store_budget_error(format!(
                "{stage} namespace entries exceed {max_entries}"
            )));
        }
        let entry = entry.map_err(|error| Error::io(stage, error))?;
        if !entry
            .file_type()
            .map_err(|error| Error::io(stage, error))?
            .is_dir()
        {
            continue;
        }
        if let Some(name) = entry.file_name().to_str() {
            names.push(name.to_string());
        }
    }
    names.compact_sort();
    Ok(names)
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn namespace_set(namespaces: &[&str]) -> BTreeSet<String> {
    namespaces
        .iter()
        .map(|namespace| (*namespace).to_string())
        .collect()
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn count_deleted_json_keys(
    engine: &FileStoreEngine,
    namespaces: &[&str],
    docs: &[StoreSnapshotJsonDoc],
) -> Result<usize> {
    let snapshot_keys = docs
        .iter()
        .map(|doc| (doc.namespace.clone(), doc.key.clone()))
        .collect_btree_set();
    let mut deleted = 0usize;
    for namespace in namespaces {
        for key in engine.list_json_keys_unlocked(namespace)? {
            if !snapshot_keys.contains(&((*namespace).to_string(), key)) {
                deleted = deleted.saturating_add(1);
            }
        }
    }
    Ok(deleted)
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn count_deleted_blob_keys(
    engine: &FileStoreEngine,
    namespaces: &[&str],
    blobs: &[StoreSnapshotBlob],
) -> Result<usize> {
    let snapshot_keys = blobs
        .iter()
        .map(|blob| (blob.namespace.clone(), blob.key.clone()))
        .collect_btree_set();
    let mut deleted = 0usize;
    for namespace in namespaces {
        for key in engine.list_blob_keys_unlocked(namespace)? {
            if !snapshot_keys.contains(&((*namespace).to_string(), key)) {
                deleted = deleted.saturating_add(1);
            }
        }
    }
    Ok(deleted)
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn move_path_if_exists(
    from: &Path,
    to: &Path,
    fsync: bool,
    stage: &'static str,
) -> Result<bool> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|error| Error::io(stage, error))?;
    }
    match fs::rename(from, to) {
        Ok(()) => {
            complete_rename_durability(from, to, fsync, stage)?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::io(stage, error)),
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn remove_path_if_exists(path: &Path, stage: &'static str) -> Result<()> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            fs::remove_dir_all(path).map_err(|error| Error::io(stage, error))
        }
        Ok(_) => fs::remove_file(path).map_err(|error| Error::io(stage, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::io(stage, error)),
    }
}

pub(super) fn remove_file_if_exists(path: &Path, stage: &'static str) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if is_not_found_or_invalid_filename(&error) => Ok(false),
        Err(error) => Err(Error::io(stage, error)),
    }
}

pub(super) fn is_not_found_or_invalid_filename(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidFilename
    )
}

pub(super) fn atomic_write(
    path: &Path,
    bytes: &[u8],
    fsync: bool,
    stage: &'static str,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| Error::io(stage, error))?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut file = fs::File::create(&tmp).map_err(|error| Error::io(stage, error))?;
        file.write_all(bytes)
            .map_err(|error| Error::io(stage, error))?;
        if fsync {
            file.sync_all().map_err(|error| Error::io(stage, error))?;
        }
    }
    fs::rename(&tmp, path).map_err(|error| Error::io(stage, error))?;
    complete_rename_durability(&tmp, path, fsync, stage)
}

pub(super) fn complete_rename_durability(
    from: &Path,
    to: &Path,
    fsync: bool,
    stage: &'static str,
) -> Result<()> {
    let mut sequence = DURABILITY_TRACE_SEQUENCE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let id = *sequence;
    *sequence = sequence.wrapping_add(1);
    drop(sequence);
    let parents = [from.parent(), to.parent()]
        .into_iter()
        .flatten()
        .collect_btree_set();
    let parent_count = if fsync { parents.len() } else { 0 };
    durability_trace(&format!("rename_begin|{id}|{parent_count}"));
    if fsync {
        for parent in parents {
            sync_directory(parent, true, stage)?;
            durability_trace(&format!("parent_sync|{id}|{}", parent.display()));
        }
    }
    durability_trace(&format!("rename_durable|{id}"));
    Ok(())
}

pub(super) fn sync_directory(path: &Path, fsync: bool, stage: &'static str) -> Result<()> {
    if fsync {
        File::open(path)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| Error::io(stage, error))?;
    }
    Ok(())
}

pub(super) fn durability_trace(_record: &str) {
    #[cfg(feature = "nonproduction-replay-harness")]
    if let Some(path) = std::env::var_os("BM_FILE_TRANSACTION_DURABILITY_TRACE") {
        if let Ok(mut trace) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(trace, "{_record}");
        }
    }
}

pub(super) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn snapshot_import_id() -> String {
    let now_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut sequence = SNAPSHOT_IMPORT_SEQUENCE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let id = *sequence;
    *sequence = sequence.wrapping_add(1);
    let thread_id = format!("{:?}", std::thread::current().id())
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>();
    format!("{}-{}-{}-{}", now_nanos, std::process::id(), thread_id, id)
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(super) fn hex_decode_to_string(value: &str) -> Option<String> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for chunk in value.as_bytes().chunks_exact(2) {
        let hex = std::str::from_utf8(chunk).ok()?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

pub(super) fn physical_key_digest(
    lane: &str,
    namespace: &str,
    key: &str,
    hex_chars: usize,
) -> String {
    let first = digest_parts(
        0xcbf2_9ce4_8422_2325,
        &[
            b"bm-store-file-v2".as_slice(),
            lane.as_bytes(),
            namespace.as_bytes(),
            key.as_bytes(),
        ],
    );
    let second = digest_parts(
        0x8422_2325_cbf2_9ce4,
        &[
            b"bm-store-file-v2-key".as_slice(),
            key.as_bytes(),
            namespace.as_bytes(),
            lane.as_bytes(),
        ],
    );
    let full = format!("{first:016x}{second:016x}");
    full[..hex_chars].to_string()
}

pub(super) fn digest_parts(seed: u64, parts: &[&[u8]]) -> u64 {
    let mut hash = seed;
    for part in parts {
        for byte in *part {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
