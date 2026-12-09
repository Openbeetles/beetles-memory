#[cfg(not(feature = "local-knowledge-sync"))]
pub(super) fn run(_args: &[String]) -> Result<String, String> {
    Err("sync-knowledge requires the local-knowledge-sync feature".to_string())
}

#[cfg(feature = "local-knowledge-sync")]
pub(super) fn run(args: &[String]) -> Result<String, String> {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use bm_sdk::{
        default_agent_subject_id, default_memory_space_id, EvidenceDocumentScope,
        LocalKnowledgeSyncConfig, MemoryCapabilityPolicy, MemoryClock, MemoryIdentity,
        MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryRuntime, MemoryScope, MemoryStoreHandle,
        NoopMemoryAuditSink, StoreBackendConfig, SubjectRegistry, SubjectScopedRuntime,
    };

    struct SystemClock;
    impl MemoryClock for SystemClock {
        fn now_secs(&self) -> u64 {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|dur| dur.as_secs().max(1))
                .unwrap_or(1)
        }
    }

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
    let store_config = match &options.store {
        super::CliStore::InMemory => {
            return Err(
                "sync-knowledge requires a persistent store (--store-sqlite PATH or --store-embedded DIR)"
                    .to_string(),
            );
        }
        super::CliStore::Sqlite(path) => StoreBackendConfig::sqlite(path, options.profile),
        super::CliStore::Embedded(root) => {
            StoreBackendConfig::embedded_persistent(root, options.profile)
        }
    }
    .map_err(|error| error.to_string())?;
    let store = MemoryStoreHandle::open(store_config).map_err(|error| error.to_string())?;
    let registry = SubjectRegistry::single_agent_default(&options.owner, &options.agent)
        .map_err(|error| error.to_string())?;
    let subject_id = default_agent_subject_id(&options.agent);
    let runtime = MemoryRuntime::builder()
        .identity(
            MemoryIdentity::new(&options.agent, &options.owner).map_err(|err| err.to_string())?,
        )
        .scope(MemoryScope::new(&options.channel, &options.chat).map_err(|err| err.to_string())?)
        .store(store)
        .subject_registry(registry)
        .scoped_runtime(SubjectScopedRuntime {
            memory_space_id: default_memory_space_id(&options.owner),
            mounted_subject_id: subject_id.clone(),
            actor_subject_id: subject_id,
            agent_id: options.agent.clone(),
            relationship_scope: None,
            projection_policy: "subject_aware_default".to_string(),
            write_policy: "subject_candidate_then_space_governance".to_string(),
        })
        .clock(Arc::new(SystemClock))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .space_knowledge_write_allowed(scope == EvidenceDocumentScope::SpaceShared)
        .build()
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

    let report = runtime
        .sync_local_knowledge_directory(&sync_config)
        .map_err(|error| error.to_string())?;
    serde_json::to_string_pretty(&report).map_err(|error| error.to_string())
}
