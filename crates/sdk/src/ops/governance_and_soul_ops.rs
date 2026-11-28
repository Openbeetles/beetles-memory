#![allow(unused_imports)]
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobResumeReport {
    pub job: PostTurnGovernanceJob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceCredentialChangedRequest {
    pub authority: crate::MemoryLearningServiceControlAuthority,
    pub credential_ref_safe_id: String,
    pub new_generation: u64,
    pub operation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceCredentialChangedReport {
    pub resumed_jobs: usize,
    pub already_applied_jobs: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceProviderPermissionChangedRequest {
    pub authority: crate::MemoryLearningServiceControlAuthority,
    pub binding_id: String,
    pub binding_revision: u64,
    pub new_generation: u64,
    pub operation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceProviderPermissionChangedReport {
    pub resumed_jobs: usize,
    pub already_applied_jobs: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobFailRequest {
    pub job_id: String,
    pub lease_owner: String,
    pub lease_epoch: u64,
    pub error_class: PostTurnGovernanceErrorClassV2,
    pub failure_stage: PostTurnGovernanceFailureStage,
    pub failure_code: PostTurnGovernanceFailureCode,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobFailReport {
    pub job: PostTurnGovernanceJob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceReconcileRequest {
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceReconcileReport {
    pub inspected: usize,
    pub created: usize,
    pub cursor_sequence: u64,
    pub has_more: bool,
    pub procedural_created: usize,
    pub procedural_cursor_sequence: u64,
    pub procedural_has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobClaimRequest {
    pub job_id: String,
    pub lease_owner: String,
    pub lease_until: u64,
    pub authority: PostTurnGovernanceAttemptAuthorityV3,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobClaimReport {
    pub job: PostTurnGovernanceJob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobRenewRequest {
    pub job_id: String,
    pub lease_owner: String,
    pub lease_epoch: u64,
    pub lease_until: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobRenewReport {
    pub job: PostTurnGovernanceJob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobRetryRequest {
    pub job_id: String,
    pub lease_owner: String,
    pub lease_epoch: u64,
    pub error_class: PostTurnGovernanceErrorClassV2,
    pub failure_stage: PostTurnGovernanceFailureStage,
    pub failure_code: PostTurnGovernanceFailureCode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobRetryReport {
    pub job: PostTurnGovernanceJob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobRunRequest {
    pub job_id: String,
    pub lease_owner: String,
    pub lease_epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobRunReport {
    pub job: PostTurnGovernanceJob,
    pub private_garden_self_work: PostTurnPrivateGardenReport,
    pub semantic_governance: PostTurnSemanticGovernanceReport,
}

#[derive(Clone, Debug)]
pub struct MemoryRetentionCompactionRequest {
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
}

#[derive(Clone, Debug)]
pub struct MemoryRetentionCompactionReport {
    pub owner: String,
    pub executed: bool,
    pub retention_quota: RuntimeRetentionQuotaReport,
    pub hygiene: MemoryHygieneOutcome,
    pub long_term_records_before: usize,
    pub long_term_records_after: usize,
    pub destructive_deletes_performed: bool,
    pub host_direct_deletion_allowed: Option<bool>,
    pub fail_closed_repair: bool,
    pub transaction: Option<MemoryWriteTransactionReport>,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug)]
pub struct MemoryInspectionRequest {
    pub query: String,
    pub system_max_len: usize,
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
}

pub struct MemoryInspectionReport {
    pub working: WorkingRecallInspection,
    pub hygiene: MemoryHygieneInspection,
    pub deferred_governance: DeferredGovernanceQueueReport,
    pub agent_skill_directory: AgentSkillDirectoryReport,
    pub agent_tool_registry: AgentToolRegistryReport,
    pub capabilities: MemoryCapabilityCatalog,
    pub operator_action_report: RuntimeOperatorActionReport,
    pub lifecycle_report: RuntimeLifecycleReport,
}

pub struct MemoryReplayRequest {
    pub chat_id: String,
    pub limit: usize,
}

#[derive(Clone, Debug)]
pub struct MemoryReplayReport {
    pub chat_id: String,
    pub inspection: IntelligenceReplayInspection,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptCommitRequest {
    pub turn: CanonicalTurnDelta,
    pub host_refs: Vec<HostOpaqueRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptCommitReport {
    pub key: ConversationKey,
    pub session_commit: SessionTurnCommitReport,
    pub transcript_commit: Option<TranscriptCommitReport>,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptReplayRequest {
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
    pub limit: usize,
    pub cursor: Option<String>,
    pub view: TranscriptReplayView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptReplayReport {
    pub slice: RedactedTranscriptSlice,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryConversationListRequest {
    pub channel_id: Option<String>,
    pub lifecycle: TranscriptCatalogLifecycle,
    pub limit: usize,
    pub cursor: Option<TranscriptQueryCursor>,
    pub view: TranscriptReplayView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryConversationListReport {
    pub page: ConversationCatalogPage,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptTimelineRequest {
    pub channel_id: String,
    pub conversation_id: String,
    pub anchor: TranscriptTimelineAnchor,
    pub limit: usize,
    pub cursor: Option<TranscriptQueryCursor>,
    pub view: TranscriptReplayView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptTimelineReport {
    pub page: TranscriptTimelinePage,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryTranscriptSearchScope {
    MountedSubject {
        channel_id: Option<String>,
    },
    ExactConversation {
        channel_id: String,
        conversation_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptSearchRequest {
    pub scope: MemoryTranscriptSearchScope,
    pub query_text: String,
    pub sort: TranscriptSearchSort,
    pub lifecycle: TranscriptSearchLifecycle,
    pub limit: usize,
    pub cursor: Option<TranscriptQueryCursor>,
    pub view: TranscriptReplayView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptSearchReport {
    pub page: TranscriptSearchPage,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptActivityRequest {
    pub channel_id: String,
    pub conversation_id: String,
    pub ranges: Vec<TranscriptUtcRange>,
    pub lifecycle: TranscriptSearchLifecycle,
    pub view: TranscriptReplayView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptActivityReport {
    pub activity: TranscriptActivityReport,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MemoryTranscriptAttrWriteRequest {
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
    pub attrs: Vec<TranscriptAttrEnvelope>,
    pub idempotency_key: Option<String>,
    pub dry_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptAttrWriteReport {
    pub key: ConversationKey,
    pub accepted_attrs: Vec<TranscriptAttrEnvelope>,
    pub rejected_attrs: Vec<TranscriptAttrWriteRejection>,
    pub redactions_preview: Vec<TranscriptRedactionReportItem>,
    pub profile_budget_applied: bool,
    pub audit_event_id: Option<String>,
    pub dry_run: bool,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptLifecycleRequest {
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
    pub turn_id: Option<String>,
    pub transition: TranscriptLifecycleTransition,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptLifecycleReport {
    pub transcript: TranscriptLifecycleReport,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptRepairRequest {
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptRepairReport {
    pub transcript: TranscriptRepairReport,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptExportRequest {
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
    pub limit: usize,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTranscriptExportReport {
    pub slice: RedactedTranscriptSlice,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemorySpaceScope {
    pub memory_space_id: String,
    pub mounted_subject_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryArchiveScope {
    Subject {
        memory_space_id: String,
        mounted_subject_id: String,
    },
    SharedProgram {
        memory_space_id: String,
    },
}

impl MemoryArchiveScope {
    pub fn subject(
        memory_space_id: impl Into<String>,
        mounted_subject_id: impl Into<String>,
    ) -> Result<Self> {
        let scope = Self::Subject {
            memory_space_id: memory_space_id.into(),
            mounted_subject_id: mounted_subject_id.into(),
        };
        scope.validate()?;
        Ok(scope)
    }

    pub fn shared_program(memory_space_id: impl Into<String>) -> Result<Self> {
        let scope = Self::SharedProgram {
            memory_space_id: memory_space_id.into(),
        };
        scope.validate()?;
        Ok(scope)
    }

    pub fn validate_exact_identity(&self, actual: &Self) -> Result<()> {
        self.validate()?;
        actual.validate()?;
        if self == actual {
            Ok(())
        } else {
            Err(Error::config(
                "memory_archive_scope",
                "archive scope kind or identity does not match exactly",
            ))
        }
    }

    pub fn memory_space_id(&self) -> &str {
        match self {
            Self::Subject {
                memory_space_id, ..
            }
            | Self::SharedProgram { memory_space_id } => memory_space_id,
        }
    }

    pub fn mounted_subject_id(&self) -> Option<&str> {
        match self {
            Self::Subject {
                mounted_subject_id, ..
            } => Some(mounted_subject_id),
            Self::SharedProgram { .. } => None,
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::Subject {
                memory_space_id,
                mounted_subject_id,
            } => {
                require_canonical_archive_identity(memory_space_id, "memory_space_id")?;
                require_canonical_archive_identity(mounted_subject_id, "mounted_subject_id")?;
            }
            Self::SharedProgram { memory_space_id } => {
                require_canonical_archive_identity(memory_space_id, "memory_space_id")?;
            }
        }
        Ok(())
    }

    pub(super) fn digest_fields(&self) -> (&'static str, &str, Option<&str>) {
        match self {
            Self::Subject {
                memory_space_id,
                mounted_subject_id,
            } => ("subject", memory_space_id, Some(mounted_subject_id)),
            Self::SharedProgram { memory_space_id } => ("shared_program", memory_space_id, None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum GovernedScopeArchiveEntryKind {
    Json,
    Event,
    Blob,
}

impl GovernedScopeArchiveEntryKind {
    pub(super) const fn discriminant(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Event => "event",
            Self::Blob => "blob",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GovernedScopeArchiveEntry {
    pub(super) kind: GovernedScopeArchiveEntryKind,
    pub(super) namespace_or_plane: String,
    pub(super) key_or_event_id: String,
    pub(super) canonical_bytes: usize,
    pub(super) content_sha256: String,
}

impl GovernedScopeArchiveEntry {
    pub fn json(namespace: &str, key: &str, value: &Value) -> Result<Self> {
        Self::from_value(GovernedScopeArchiveEntryKind::Json, namespace, key, value)
    }

    pub fn event(plane: &str, event_id: &str, value: &Value) -> Result<Self> {
        Self::from_value(GovernedScopeArchiveEntryKind::Event, plane, event_id, value)
    }

    pub fn blob(namespace: &str, key: &str, value: &[u8]) -> Result<Self> {
        require_canonical_archive_identity(namespace, "namespace_or_plane")?;
        require_canonical_archive_identity(key, "key_or_event_id")?;
        Ok(Self {
            kind: GovernedScopeArchiveEntryKind::Blob,
            namespace_or_plane: namespace.to_string(),
            key_or_event_id: key.to_string(),
            canonical_bytes: value.len(),
            content_sha256: format!("{:x}", Sha256::digest(value)),
        })
    }

    pub(super) fn from_value(
        kind: GovernedScopeArchiveEntryKind,
        namespace_or_plane: &str,
        key_or_event_id: &str,
        value: &Value,
    ) -> Result<Self> {
        require_canonical_archive_identity(namespace_or_plane, "namespace_or_plane")?;
        require_canonical_archive_identity(key_or_event_id, "key_or_event_id")?;
        let canonical = canonical_archive_json(value)?;
        Ok(Self {
            kind,
            namespace_or_plane: namespace_or_plane.to_string(),
            key_or_event_id: key_or_event_id.to_string(),
            canonical_bytes: canonical.len(),
            content_sha256: format!("{:x}", Sha256::digest(&canonical)),
        })
    }
}

pub const GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION: u32 = 2;

pub(super) const GOVERNED_SCOPE_ARCHIVE_ROOT_DIGEST_DOMAIN: &str =
    "beetle_memory_governed_scope_archive_root_v2";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GovernedScopeArchiveRootV2 {
    pub schema_version: u32,
    pub store_schema_id: String,
    pub store_schema_version: u32,
    pub scope: MemoryArchiveScope,
    pub private_material_policy: MemorySpacePrivateMaterialPolicy,
    pub json_doc_count: u64,
    pub event_count: u64,
    pub blob_count: u64,
    pub json_bytes: u64,
    pub event_bytes: u64,
    pub blob_bytes: u64,
    pub closure_sha256: String,
}

impl GovernedScopeArchiveRootV2 {
    pub fn build(
        scope: MemoryArchiveScope,
        private_material_policy: MemorySpacePrivateMaterialPolicy,
        entries: impl IntoIterator<Item = GovernedScopeArchiveEntry>,
    ) -> Result<Self> {
        scope.validate()?;
        let mut entries = entries.into_iter().collect::<Vec<_>>();
        entries.compact_sort_by(|left, right| {
            left.kind
                .cmp(&right.kind)
                .then_with(|| left.namespace_or_plane.cmp(&right.namespace_or_plane))
                .then_with(|| left.key_or_event_id.cmp(&right.key_or_event_id))
        });
        if entries.windows(2).any(|pair| {
            pair[0].kind == pair[1].kind
                && pair[0].namespace_or_plane == pair[1].namespace_or_plane
                && pair[0].key_or_event_id == pair[1].key_or_event_id
        }) {
            return Err(Error::config(
                "governed_scope_archive_root",
                "archive entries contain a duplicate canonical address",
            ));
        }

        let mut json_doc_count = 0_usize;
        let mut event_count = 0_usize;
        let mut blob_count = 0_usize;
        let mut json_bytes = 0_usize;
        let mut event_bytes = 0_usize;
        let mut blob_bytes = 0_usize;
        for entry in &entries {
            match entry.kind {
                GovernedScopeArchiveEntryKind::Json => {
                    json_doc_count = json_doc_count.checked_add(1).ok_or_else(|| {
                        Error::config("governed_scope_archive_root", "JSON count overflow")
                    })?;
                    json_bytes =
                        json_bytes
                            .checked_add(entry.canonical_bytes)
                            .ok_or_else(|| {
                                Error::config(
                                    "governed_scope_archive_root",
                                    "JSON byte count overflow",
                                )
                            })?;
                }
                GovernedScopeArchiveEntryKind::Event => {
                    event_count = event_count.checked_add(1).ok_or_else(|| {
                        Error::config("governed_scope_archive_root", "event count overflow")
                    })?;
                    event_bytes =
                        event_bytes
                            .checked_add(entry.canonical_bytes)
                            .ok_or_else(|| {
                                Error::config(
                                    "governed_scope_archive_root",
                                    "event byte count overflow",
                                )
                            })?;
                }
                GovernedScopeArchiveEntryKind::Blob => {
                    blob_count = blob_count.checked_add(1).ok_or_else(|| {
                        Error::config("governed_scope_archive_root", "blob count overflow")
                    })?;
                    blob_bytes =
                        blob_bytes
                            .checked_add(entry.canonical_bytes)
                            .ok_or_else(|| {
                                Error::config(
                                    "governed_scope_archive_root",
                                    "blob byte count overflow",
                                )
                            })?;
                }
            }
        }

        let closure_sha256 = archive_root_digest(
            &scope,
            private_material_policy,
            ArchiveRootCounts {
                json_docs: json_doc_count,
                events: event_count,
                blobs: blob_count,
                json_bytes,
                event_bytes,
                blob_bytes,
            },
            &entries,
        )?;
        Ok(Self {
            schema_version: GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION,
            store_schema_id: STORE_SCHEMA_ID.to_string(),
            store_schema_version: STORE_SCHEMA_VERSION,
            scope,
            private_material_policy,
            json_doc_count: bounded_archive_count("json_doc_count", json_doc_count)?,
            event_count: bounded_archive_count("event_count", event_count)?,
            blob_count: bounded_archive_count("blob_count", blob_count)?,
            json_bytes: bounded_archive_count("json_bytes", json_bytes)?,
            event_bytes: bounded_archive_count("event_bytes", event_bytes)?,
            blob_bytes: bounded_archive_count("blob_bytes", blob_bytes)?,
            closure_sha256,
        })
    }
}

pub(super) fn require_canonical_archive_identity(value: &str, field: &str) -> Result<()> {
    if value.trim().is_empty() || value != value.trim() {
        return Err(Error::config(
            "memory_archive_scope",
            format!("{field} must be a canonical non-empty value"),
        ));
    }
    Ok(())
}

pub(super) fn bounded_archive_count(field: &str, value: usize) -> Result<u64> {
    u64::try_from(value).map_err(|_| {
        Error::config(
            "governed_scope_archive_root",
            format!("{field} cannot be represented by the fixed-size archive root"),
        )
    })
}

pub(super) fn canonical_archive_json(value: &Value) -> Result<Vec<u8>> {
    fn write(value: &Value, output: &mut Vec<u8>) -> Result<()> {
        match value {
            Value::Array(values) => {
                output.push(b'[');
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        output.push(b',');
                    }
                    write(value, output)?;
                }
                output.push(b']');
            }
            Value::Object(values) => {
                output.push(b'{');
                let mut keys = values.keys().collect::<Vec<_>>();
                keys.compact_sort();
                for (index, key) in keys.into_iter().enumerate() {
                    if index != 0 {
                        output.push(b',');
                    }
                    serde_json::to_writer(&mut *output, key).map_err(|error| {
                        Error::config("governed_scope_archive_json", error.to_string())
                    })?;
                    output.push(b':');
                    write(&values[key], output)?;
                }
                output.push(b'}');
            }
            _ => serde_json::to_writer(&mut *output, value)
                .map_err(|error| Error::config("governed_scope_archive_json", error.to_string()))?,
        }
        Ok(())
    }

    let mut output = Vec::new();
    write(value, &mut output)?;
    Ok(output)
}

pub(super) struct ArchiveRootCounts {
    pub(super) json_docs: usize,
    pub(super) events: usize,
    pub(super) blobs: usize,
    pub(super) json_bytes: usize,
    pub(super) event_bytes: usize,
    pub(super) blob_bytes: usize,
}

pub(super) fn archive_root_digest(
    scope: &MemoryArchiveScope,
    private_material_policy: MemorySpacePrivateMaterialPolicy,
    counts: ArchiveRootCounts,
    entries: &[GovernedScopeArchiveEntry],
) -> Result<String> {
    let mut hasher = Sha256::new();
    hash_archive_field(
        &mut hasher,
        GOVERNED_SCOPE_ARCHIVE_ROOT_DIGEST_DOMAIN.as_bytes(),
    );
    hash_archive_field(
        &mut hasher,
        &GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION.to_be_bytes(),
    );
    hash_archive_field(&mut hasher, STORE_SCHEMA_ID.as_bytes());
    hash_archive_field(&mut hasher, &STORE_SCHEMA_VERSION.to_be_bytes());
    let (scope_kind, memory_space_id, mounted_subject_id) = scope.digest_fields();
    hash_archive_field(&mut hasher, scope_kind.as_bytes());
    hash_archive_field(&mut hasher, memory_space_id.as_bytes());
    hash_archive_field(
        &mut hasher,
        mounted_subject_id.unwrap_or_default().as_bytes(),
    );
    hash_archive_field(
        &mut hasher,
        match private_material_policy {
            MemorySpacePrivateMaterialPolicy::ExcludePrivate => b"exclude_private",
            MemorySpacePrivateMaterialPolicy::IncludePrivate => b"include_private",
        },
    );
    for count in [
        counts.json_docs,
        counts.events,
        counts.blobs,
        counts.json_bytes,
        counts.event_bytes,
        counts.blob_bytes,
    ] {
        let count = u64::try_from(count).map_err(|_| {
            Error::config(
                "governed_scope_archive_root",
                "archive count cannot be represented canonically",
            )
        })?;
        hash_archive_field(&mut hasher, &count.to_be_bytes());
    }
    for entry in entries {
        hash_archive_field(&mut hasher, entry.kind.discriminant().as_bytes());
        hash_archive_field(&mut hasher, entry.namespace_or_plane.as_bytes());
        hash_archive_field(&mut hasher, entry.key_or_event_id.as_bytes());
        let canonical_bytes = u64::try_from(entry.canonical_bytes).map_err(|_| {
            Error::config(
                "governed_scope_archive_root",
                "entry byte count cannot be represented canonically",
            )
        })?;
        hash_archive_field(&mut hasher, &canonical_bytes.to_be_bytes());
        hash_archive_field(&mut hasher, entry.content_sha256.as_bytes());
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(super) fn hash_archive_field(hasher: &mut Sha256, field: &[u8]) {
    hasher.update((field.len() as u64).to_be_bytes());
    hasher.update(field);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySpaceProjectionScope {
    pub scope: MemoryArchiveScope,
    pub private_material_policy: MemorySpacePrivateMaterialPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySpaceExportRequest {
    pub scope: MemoryArchiveScope,
    pub private_material_policy: MemorySpacePrivateMaterialPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySpacePrivateMaterialPolicy {
    ExcludePrivate,
    IncludePrivate,
}

impl MemorySpacePrivateMaterialPolicy {
    pub const fn includes_private(self) -> bool {
        matches!(self, Self::IncludePrivate)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemorySpaceExportReport {
    pub projection_scope: MemorySpaceProjectionScope,
    pub archive: MemorySpaceArchive,
    pub privacy_redactions: usize,
}

#[derive(Clone, PartialEq)]
pub struct MemorySpaceArchive {
    pub(super) root: GovernedScopeArchiveRootV2,
    pub(super) snapshot: StoreSnapshot,
}

impl std::fmt::Debug for MemorySpaceArchive {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let report = self.snapshot.export_report();
        formatter
            .debug_struct("MemorySpaceArchive")
            .field("root", &self.root)
            .field("diagnostic_schema_id", &report.schema_id)
            .field("diagnostic_json_doc_count", &report.json_docs)
            .field("blob_count", &report.blobs)
            .field("diagnostic_event_count", &report.events)
            .finish()
    }
}

impl MemorySpaceArchive {
    pub(crate) fn from_snapshot(root: GovernedScopeArchiveRootV2, snapshot: StoreSnapshot) -> Self {
        Self { root, snapshot }
    }

    pub fn root(&self) -> &GovernedScopeArchiveRootV2 {
        &self.root
    }

    pub fn to_verified_bytes(&self) -> Result<Vec<u8>> {
        crate::encode_verified_memory_space_archive(self)
    }

    pub fn from_verified_bytes(bytes: &[u8]) -> Result<Self> {
        crate::decode_verified_memory_space_archive(bytes)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn with_replaced_root_for_nonproduction_harness(
        &self,
        root: GovernedScopeArchiveRootV2,
    ) -> Self {
        Self {
            root,
            snapshot: self.snapshot.clone(),
        }
    }

    pub(crate) fn snapshot(&self) -> &StoreSnapshot {
        &self.snapshot
    }

    pub fn contains_json_namespace(&self, namespace: &str) -> bool {
        self.snapshot
            .json_docs
            .iter()
            .any(|doc| doc.namespace == namespace)
    }

    pub fn contains_json_address(&self, namespace: &str, key: &str) -> bool {
        self.snapshot
            .json_docs
            .iter()
            .any(|doc| doc.namespace == namespace && doc.key == key)
    }

    pub fn json_doc_count(&self) -> usize {
        self.snapshot.json_docs.len()
    }

    pub fn contains_event_plane(&self, plane: &str) -> bool {
        self.snapshot
            .events
            .iter()
            .any(|event| event.plane == plane)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemorySpaceImportRequest {
    pub scope: MemoryArchiveScope,
    pub expected_private_material_policy: MemorySpacePrivateMaterialPolicy,
    pub archive: MemorySpaceArchive,
}

/// A disclosed archive cannot replace local learning authority or reverse a
/// terminal transcript privacy decision. No source identity or body is exposed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySpaceImportConflict {
    ProtectedTranscriptSourceMissing,
    ExistingTranscriptDiffers,
}

impl std::fmt::Display for MemorySpaceImportConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::ProtectedTranscriptSourceMissing => "archive omits a retained local transcript source; preserve its current projection",
            Self::ExistingTranscriptDiffers => "archive differs from an existing transcript; use explicit transcript lifecycle control",
        })
    }
}

impl std::error::Error for MemorySpaceImportConflict {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySpaceImportReport {
    pub imported_scope: MemoryArchiveScope,
    pub archive_root: GovernedScopeArchiveRootV2,
    pub deleted_json_docs: usize,
    pub inserted_json_docs: usize,
    pub deleted_events: usize,
    pub inserted_events: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryRecoverRequest {
    pub trigger: RuntimeLifecycleTrigger,
    pub mode_input: RuntimeLifecycleModeInput,
}

pub struct MemoryRecoverReport {
    pub report: crate::SoulKernelRecoveryReport,
    pub transaction: Option<MemoryWriteTransactionReport>,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryCloseRequest {
    pub reason: String,
}

pub struct MemoryCloseReport {
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeOperatorAction {
    InspectMemoryStatus,
    LongTermMemoryControl,
    LongTermMemoryPolicyControl,
    RecoverSoulKernel,
    CloseRuntime,
}

impl RuntimeOperatorAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InspectMemoryStatus => "inspect_memory_status",
            Self::LongTermMemoryControl => "long_term_memory_control",
            Self::LongTermMemoryPolicyControl => "long_term_memory_policy_control",
            Self::RecoverSoulKernel => "recover_soul_kernel",
            Self::CloseRuntime => "close_runtime",
        }
    }
}

pub struct RuntimeOperatorActionReport {
    pub action: RuntimeOperatorAction,
    pub accepted: bool,
    pub lifecycle: RuntimeLifecycleReport,
    pub surface: crate::MemoryOperatorSurfaceSummary,
    pub diagnosis: RuntimeLifecycleDiagnosisReport,
    pub safe_actions_available: Vec<String>,
}
