//! One scoped archive owner per row. Scope and namespace prefixes permit an
//! ordered range on the existing (namespace,key) B-tree on every backend.
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArchiveRecallAddress {
    pub schema_version: u32,
    pub physical_key: String,
    pub revision: u64,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub owner_kind: RecallIndexAddressKind,
    pub owner_namespace: String,
    pub owner_key: String,
    pub entries: Vec<RecallIndexAddress>,
    pub entries_digest: String,
}

impl ArchiveRecallAddress {
    pub(crate) const OWNER_NAMESPACES: &[&str] = &[
        "session",
        "session_summary",
        "active_work",
        "turn_ledger",
        "conversation_transcript_alias",
        "daily",
        "memory",
    ];

    pub(crate) fn prefix(space: &str, subject: &str, namespace: Option<&str>) -> Result<String> {
        let scope = recall_index_physical_key("archive_scope", &[space, subject])?;
        match namespace {
            Some(ns) => Ok(format!(
                "{scope}:{}:",
                recall_index_physical_key("archive_namespace", &[ns])?
            )),
            None => Ok(format!("{scope}:")),
        }
    }
    pub(crate) fn key(
        space: &str,
        subject: &str,
        kind: RecallIndexAddressKind,
        ns: &str,
        key: &str,
    ) -> Result<String> {
        let prefix = Self::prefix(space, subject, Some(ns))?;
        Ok(format!(
            "{prefix}{}",
            recall_index_physical_key(kind.tag(), &[key])?
        ))
    }
    pub(crate) fn new(
        revision: u64,
        space: &str,
        subject: &str,
        kind: RecallIndexAddressKind,
        ns: &str,
        key: &str,
        entries: Vec<RecallIndexAddress>,
    ) -> Result<Self> {
        let mut row = Self {
            schema_version: RECALL_INDEX_SCHEMA_VERSION,
            revision,
            physical_key: Self::key(space, subject, kind, ns, key)?,
            memory_space_id: space.into(),
            mounted_subject_id: subject.into(),
            owner_kind: kind,
            owner_namespace: ns.into(),
            owner_key: key.into(),
            entries,
            entries_digest: String::new(),
        };
        row.entries_digest = recall_index_entries_digest(
            Self::KIND,
            RECALL_INDEX_SCHEMA_VERSION,
            revision,
            &row.scope_digest_parts(),
            &row.entries,
        )?;
        row.validate()?;
        Ok(row)
    }
    pub(crate) fn from_address(
        revision: u64,
        space: &str,
        subject: &str,
        address: RecallIndexAddress,
    ) -> Result<Self> {
        let namespace = address.namespace.clone();
        let key = address.key.clone();
        Self::new(
            revision,
            space,
            subject,
            address.kind,
            &namespace,
            &key,
            vec![address],
        )
    }
    pub(crate) fn with_entries(
        &self,
        revision: u64,
        entries: Vec<RecallIndexAddress>,
    ) -> Result<Self> {
        Self::new(
            revision,
            &self.memory_space_id,
            &self.mounted_subject_id,
            self.owner_kind,
            &self.owner_namespace,
            &self.owner_key,
            entries,
        )
    }
}

impl RecallIndexAddressKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Blob => "blob",
        }
    }
}

impl TypedRecallIndex for ArchiveRecallAddress {
    const KIND: &'static str = "archive_recall_address";
    const NAMESPACE: &'static str = ARCHIVE_RECALL_ADDRESS_NAMESPACE;
    const MAX_ENTRIES: usize = 1;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
    fn physical_key(&self) -> &str {
        &self.physical_key
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn entry_count(&self) -> usize {
        self.entries.len()
    }
    fn entries(&self) -> &[RecallIndexAddress] {
        &self.entries
    }
    fn entries_digest(&self) -> &str {
        &self.entries_digest
    }
    fn expected_physical_key(&self) -> Result<String> {
        if self.entries.iter().any(|entry| {
            entry.kind != self.owner_kind
                || entry.namespace != self.owner_namespace
                || entry.key != self.owner_key
        }) {
            return Err(Error::config(
                "archive_recall_address",
                "row points to another owner",
            ));
        }
        Self::key(
            &self.memory_space_id,
            &self.mounted_subject_id,
            self.owner_kind,
            &self.owner_namespace,
            &self.owner_key,
        )
    }
    fn scope_digest_parts(&self) -> Vec<&str> {
        vec![
            &self.memory_space_id,
            &self.mounted_subject_id,
            self.owner_kind.tag(),
            &self.owner_namespace,
            &self.owner_key,
        ]
    }
}

pub(crate) fn map_keys<T>(
    json: &std::collections::BTreeMap<(String, String), T>,
    prefix: &str,
    after: &str,
    limit: usize,
) -> Vec<String> {
    use std::ops::Bound::{Excluded, Unbounded};
    let ns = ArchiveRecallAddress::NAMESPACE;
    let start = (ns.to_owned(), prefix.max(after).to_owned());
    json.range((Excluded(start), Unbounded))
        .map(|((n, k), _)| (n, k))
        .take_while(|(n, k)| *n == ns && k.starts_with(prefix))
        .take(limit)
        .map(|(_, k)| k.clone())
        .collect()
}
