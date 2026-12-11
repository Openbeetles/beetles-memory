#[cfg(not(feature = "local-knowledge-sync"))]
pub(super) fn run(_args: &[String]) -> Result<String, String> {
    Err("sync-knowledge requires the local-knowledge-sync feature".to_string())
}

#[cfg(feature = "local-knowledge-sync")]
pub(super) fn run(args: &[String]) -> Result<String, String> {
    use std::path::PathBuf;

    use bm_entry::EntryRuntime;
    use bm_sdk::{EvidenceDocumentScope, LocalKnowledgeSyncConfig, MemoryPrivacyClass};

    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(
            "bm memory sync-knowledge --dir <path> --collection <id> [--scope subject_private|space_shared] [--prune-missing] [--max-file-bytes N] [--target-part-bytes N] --profile <profile> [--store-sqlite PATH]"
                .into(),
        );
    }

    let mut store_args = Vec::new();
    let mut dir: Option<PathBuf> = None;
    let mut collection: Option<String> = None;
    let mut scope = EvidenceDocumentScope::SubjectPrivate;
    let mut prune_missing = false;
    let mut max_file_bytes: Option<usize> = None;
    let mut target_part_bytes: Option<usize> = None;

    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        if flag == "--prune-missing" {
            prune_missing = true;
            continue;
        }
        let value = iter
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        match flag.as_str() {
            "--dir" => dir = Some(PathBuf::from(value)),
            "--collection" => collection = Some(value.clone()),
            "--scope" => match value.as_str() {
                "subject_private" => scope = EvidenceDocumentScope::SubjectPrivate,
                "space_shared" => scope = EvidenceDocumentScope::SpaceShared,
                other => return Err(format!("unsupported sync scope: {other}")),
            },
            "--max-file-bytes" => {
                max_file_bytes = Some(
                    value
                        .parse()
                        .map_err(|_| "max-file-bytes must be a positive integer".to_string())?,
                );
            }
            "--target-part-bytes" => {
                target_part_bytes = Some(
                    value
                        .parse()
                        .map_err(|_| "target-part-bytes must be a positive integer".to_string())?,
                );
            }
            "--profile" | "--store-sqlite" | "--store-embedded" | "--agent" | "--owner"
            | "--channel" | "--chat" | "--chat-id" => {
                store_args.push(flag.clone());
                store_args.push(value.clone());
            }
            other => return Err(format!("unknown sync-knowledge option: {other}")),
        }
    }

    let root_dir = dir.ok_or_else(|| "--dir is required".to_string())?;
    let collection_id = collection
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| "--collection is required".to_string())?;
    let options = super::CliOptions::parse(&store_args)?;
    if matches!(options.store, super::CliStore::InMemory) {
        return Err(
            "sync-knowledge requires a persistent store (--store-sqlite PATH or --store-embedded DIR)"
                .to_string(),
        );
    }
    let entry_config = options.entry_config()?;
    let entry = EntryRuntime::builder(entry_config)
        .space_knowledge_write_allowed(scope == EvidenceDocumentScope::SpaceShared)
        .open()
        .map_err(|error| error.to_string())?;

    let mut sync_config = LocalKnowledgeSyncConfig::new(root_dir, collection_id);
    sync_config.scope = scope;
    sync_config.privacy = match scope {
        EvidenceDocumentScope::SubjectPrivate => MemoryPrivacyClass::SharedWithSubject,
        EvidenceDocumentScope::SpaceShared => MemoryPrivacyClass::PublicRuntime,
    };
    sync_config.prune_missing = prune_missing;
    if let Some(max_bytes) = max_file_bytes {
        sync_config.max_file_bytes = max_bytes;
    }
    if let Some(part_bytes) = target_part_bytes {
        sync_config.target_part_bytes = part_bytes;
    }

    let report = entry
        .sync_local_knowledge_directory(&sync_config)
        .map_err(|error| error.to_string())?;
    serde_json::to_string_pretty(&report).map_err(|error| error.to_string())
}

#[cfg(all(test, feature = "local-knowledge-sync"))]
mod tests {
    use super::run;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_profile_name() -> &'static str {
        #[cfg(target_os = "macos")]
        {
            "profile-desktop-macos-standalone-memory"
        }
        #[cfg(target_os = "windows")]
        {
            "profile-desktop-windows-embedded-sdk"
        }
        #[cfg(target_os = "linux")]
        {
            "profile-desktop-linux-embedded-sdk"
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            "profile-esp-embedded-sdk"
        }
    }

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("bm-cli-sync-{label}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn sync_knowledge_rejects_in_memory_and_routes_through_entry_runtime() {
        let root = temp_dir("entry-route");
        let docs = root.join("docs");
        std::fs::create_dir_all(&docs).expect("docs dir");
        std::fs::write(docs.join("note.md"), "# Guide\nUse EntryRuntime.\n").expect("write note");
        let sqlite_path = root.join("knowledge.sqlite3");

        let in_memory_err = run(&[
            "--dir".into(),
            docs.display().to_string(),
            "--collection".into(),
            "notes".into(),
            "--profile".into(),
            test_profile_name().into(),
        ])
        .unwrap_err();
        assert!(
            in_memory_err.contains("persistent store"),
            "{in_memory_err}"
        );

        for scope in ["subject_private", "space_shared"] {
            let rendered = run(&[
                "--dir".into(),
                docs.display().to_string(),
                "--collection".into(),
                format!("notes-{scope}"),
                "--scope".into(),
                scope.into(),
                "--profile".into(),
                test_profile_name().into(),
                "--store-sqlite".into(),
                sqlite_path.display().to_string(),
            ])
            .expect("sync-knowledge succeeds via EntryRuntime");
            let value: serde_json::Value =
                serde_json::from_str(&rendered).expect("valid report json");
            assert_eq!(value["scanned_files"], 1, "{rendered}");
            assert_eq!(value["created_documents"], 1, "{rendered}");
            assert_eq!(value["transactions_committed"], 1, "{rendered}");
        }

        std::fs::remove_dir_all(root).expect("cleanup");
    }
}
