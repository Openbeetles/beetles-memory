//! Index, archive catalog, daily archive, and graph-residue materialization on `RecallReadContext`.

use bm_core::memory::{
    memory_graph_scope_prefix, ConversationCatalogHead, ConversationKey, PrivateFactScope,
    TranscriptReplayView, MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_EDGE_NAMESPACE, MEMORY_GRAPH_INDEX_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::runtime::transcript_store::keys::{catalog_state_key, TranscriptCatalogState};
use crate::storage::schema::{
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
};
use crate::storage::transcript_index::{catalog_head_key, CatalogWindowQuery};

use super::context::RecallReadContext;
use super::index::{
    ArchiveRecallAddress, RecallIndexAddress, RecallIndexAddressKind, TypedRecallIndex,
};
use super::view::MaterializedArchiveCatalog;

impl RecallReadContext<'_> {
    pub(crate) fn materialize_typed_index<T: TypedRecallIndex>(
        &mut self,
        physical_key: &str,
    ) -> Result<Option<T>> {
        self.materialize_selected_index::<T>(physical_key, |_| true)
    }

    pub(crate) fn materialize_selected_index<T: TypedRecallIndex>(
        &mut self,
        physical_key: &str,
        select: impl Fn(&RecallIndexAddress) -> bool,
    ) -> Result<Option<T>> {
        let Some(index) = self.read_typed_index::<T>(physical_key)? else {
            return Ok(None);
        };
        let json_addresses = index
            .entries()
            .iter()
            .filter(|entry| select(entry))
            .filter(|entry| entry.kind == RecallIndexAddressKind::Json)
            .map(|entry| (entry.namespace.clone(), entry.key.clone()))
            .collect::<Vec<_>>();
        self.read_json_values(&json_addresses)?;
        for entry in index.entries().iter().filter(|entry| select(entry)) {
            match entry.kind {
                RecallIndexAddressKind::Json => {
                    let value = self
                        .json_cache
                        .get(&(entry.namespace.clone(), entry.key.clone()))
                        .and_then(Option::as_ref)
                        .ok_or_else(|| {
                            Error::config(
                                "typed_recall_index_entry",
                                format!(
                                    "{} declared JSON owner is missing at {}/{}",
                                    T::KIND,
                                    entry.namespace,
                                    entry.key
                                ),
                            )
                        })?;
                    let bytes = bm_core::compact_runtime::json::to_vec(value).map_err(|error| {
                        Error::config("typed_recall_index_entry", error.to_string())
                    })?;
                    verify_entry_digest::<T>(entry, &bytes)?;
                }
                RecallIndexAddressKind::Blob => {
                    let value = self
                        .read_blob(&entry.namespace, &entry.key)?
                        .ok_or_else(|| {
                            Error::config(
                                "typed_recall_index_entry",
                                format!(
                                    "{} declared blob owner is missing at {}/{}",
                                    T::KIND,
                                    entry.namespace,
                                    entry.key
                                ),
                            )
                        })?;
                    verify_entry_digest::<T>(entry, &value)?;
                }
            }
        }
        Ok(Some(index))
    }

    pub(crate) fn materialize_transcript_catalog_head(
        &mut self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<Option<ConversationCatalogHead>> {
        self.read_json_value(
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &catalog_head_key(key, subject),
        )?
        .map(bm_core::compact_runtime::json::from_value)
        .transpose()
        .map_err(|error| Error::config("production_recall_materialize", error.to_string()))
    }

    pub(crate) fn materialize_archive_catalog(
        &mut self,
        space: &str,
        scope: &PrivateFactScope,
        channel: &str,
        limit: usize,
    ) -> Result<Vec<ConversationKey>> {
        let subject = scope.mounted().subject_id.as_str();
        let state_key = catalog_state_key(space, subject, Some(channel));
        let state: Option<TranscriptCatalogState> = self
            .read_json_value(TRANSCRIPT_CATALOG_STATE_NAMESPACE, &state_key)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| Error::config("store_catalog_read_session", error.to_string()))?;
        let count = if let Some(state) = &state {
            state.validate(space, subject, Some(channel))?;
            state.active_or_archived_count
        } else {
            0
        };
        let rows = self.snap.query_catalog_window(&CatalogWindowQuery {
            space,
            subject,
            channel: Some(channel),
            conversation: None,
            view: TranscriptReplayView::HostUi,
            include_archived: true,
            after: None,
            limit,
        })?;
        let mut heads: Vec<ConversationCatalogHead> = rows.into_iter().map(|(_, h)| h).collect();
        if heads.len() as u64 != count.min(limit as u64) {
            return Err(Error::config(
                "store_catalog_read_session",
                "scoped directory window differs from the pinned catalog count",
            ));
        }
        heads.retain(|head| head.may_contain(scope));
        let keys = heads.iter().map(|head| head.key.clone()).collect();
        self.archive_catalog = Some(MaterializedArchiveCatalog {
            space: space.to_owned(),
            subject: subject.to_owned(),
            channel: channel.to_owned(),
            complete: count <= limit as u64,
            heads,
        });
        Ok(keys)
    }

    pub(crate) fn materialize_daily_archive(&mut self, space: &str, subject: &str) -> Result<()> {
        let prefix = ArchiveRecallAddress::prefix(space, subject, Some("daily"))?;
        let mut after: Option<String> = None;
        loop {
            let keys = self.snap.list_json_keys_prefix_window(
                ArchiveRecallAddress::NAMESPACE,
                &prefix,
                after.as_deref(),
                16,
            )?;
            let done = keys.len() < 16;
            for key in keys {
                if after.as_deref().is_some_and(|prev| key.as_str() <= prev)
                    || !key.starts_with(&prefix)
                {
                    return Err(Error::config(
                        "store_catalog_read_session",
                        "archive range returned an invalid address",
                    ));
                }
                self.materialize_typed_index::<ArchiveRecallAddress>(&key)?
                    .ok_or_else(|| {
                        Error::config(
                            "store_catalog_read_session",
                            "archive range references missing owner",
                        )
                    })?;
                after = Some(key);
            }
            if done {
                return Ok(());
            }
        }
    }

    /// A missing graph manifest means empty only if all its dependency lanes are empty in this
    /// same snapshot. Never enumerates another subject.
    pub(crate) fn graph_has_residue(&mut self, space: &str, subject: &str) -> Result<bool> {
        let prefix = memory_graph_scope_prefix(space, subject);
        for namespace in [
            MEMORY_GRAPH_REVISION_NAMESPACE,
            MEMORY_GRAPH_INDEX_NAMESPACE,
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_NODE_NAMESPACE,
            MEMORY_GRAPH_EDGE_NAMESPACE,
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
        ] {
            if !self
                .snap
                .list_json_keys_prefix_window(namespace, &prefix, None, 1)?
                .is_empty()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn verify_entry_digest<T: TypedRecallIndex>(
    entry: &RecallIndexAddress,
    bytes: &[u8],
) -> Result<()> {
    let observed = format!("sha256:{:x}", Sha256::digest(bytes));
    if observed != entry.content_sha256 {
        return Err(Error::config(
            "typed_recall_index_entry",
            format!("{} declared owner content digest drift", T::KIND),
        ));
    }
    Ok(())
}
