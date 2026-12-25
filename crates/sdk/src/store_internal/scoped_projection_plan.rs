//! Stateless, backend-neutral scoped projection replacement planner shared by
//! InMemory, SQLite, and Embedded store engines.
//!
//! All JSON preservation decisions delegate to the single W0-2B namespace
//! registry via `engine::json_document_is_preserved_by_scoped_projection`.
//! `replace_snapshot` is intentionally excluded from this planner.

use std::collections::BTreeSet;

use bm_core::{Error, Result};
use serde_json::Value;

use super::config::StoreCapacityBudget;
use super::engine;
use super::perception::PERCEPTION_MEDIA_NAMESPACE;
use super::platform::scoped_projection_source::{self, PreparedSourceClosure};
use super::platform::subject_authority;
use super::snapshot::{StoreSnapshotBlob, StoreSnapshotJsonDoc};
use super::transaction::{
    validate_scoped_projection_post_image, StoreBackendUsage, StoreTransactionAdmission,
};
use super::unified_transcript::{self, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE};

pub(crate) trait ScopedProjectionBackendView {
    fn get_json(&mut self, namespace: &str, key: &str) -> Result<Option<Value>>;
    fn json_exists(&mut self, namespace: &str, key: &str) -> Result<bool>;
    fn load_actual_projection(
        &mut self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection>;
    fn blob_len(&mut self, namespace: &str, key: &str) -> Result<Option<usize>>;
    fn blob_exists(&mut self, namespace: &str, key: &str) -> Result<bool> {
        Ok(self.blob_len(namespace, key)?.is_some())
    }
    fn read_old_visual_blob(&mut self, key: &str) -> Result<Option<Vec<u8>>>;
    fn event_id_exists(&mut self, event_id: &str) -> Result<bool>;
    fn whole_store_pre_usage(&self) -> Option<StoreBackendUsage>;
}

pub(crate) struct ScopedProjectionReplacePlan {
    pub(crate) deleted_json: BTreeSet<(String, String)>,
    pub(crate) deleted_event_ids: BTreeSet<String>,
    pub(crate) deleted_blobs: Vec<(String, String)>,
    pub(crate) incoming_blobs: Vec<StoreSnapshotBlob>,
    pub(crate) source_closure: PreparedSourceClosure,
}

pub(crate) fn plan_scoped_projection_replace(
    request: &crate::StoreScopedProjectionReplaceRequest,
    media_blobs: Option<&[StoreSnapshotBlob]>,
    admission: &StoreTransactionAdmission,
    view: &mut impl ScopedProjectionBackendView,
) -> Result<ScopedProjectionReplacePlan> {
    let capacity = admission.operation_capacity();
    if media_blobs.is_none() {
        engine::reject_visual_episode_in_plain_scoped_replace(request)?;
    }

    subject_authority::validate_scoped_replacement(admission, request, |namespace, key| {
        view.get_json(namespace, key)
    })?;

    let actual = view.load_actual_projection(request, capacity)?;
    let source_closure =
        scoped_projection_source::prepare(request, &actual, capacity, |namespace, key| {
            view.get_json(namespace, key)
        })?;

    let mut deleted_json = BTreeSet::new();
    let mut before_docs = Vec::new();
    for doc in actual.json_docs {
        if !engine::json_document_is_preserved_by_scoped_projection(
            &doc.namespace,
            &doc.value,
            request,
        )? {
            deleted_json.insert((doc.namespace.clone(), doc.key.clone()));
            before_docs.push(doc);
        }
    }

    let deleted_event_ids = actual
        .events
        .into_iter()
        .filter(|event| engine::event_is_replaced_by_scoped_projection(event, request))
        .map(|event| event.event_id)
        .collect::<BTreeSet<_>>();

    let (deleted_blobs, incoming_blobs) = if let Some(blobs) = media_blobs {
        let (transcript_blobs, visual_blobs): (Vec<_>, Vec<_>) = blobs
            .iter()
            .cloned()
            .partition(|blob| blob.namespace == CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE);

        let tx_blob_plan = unified_transcript::plan_scoped_transcript_blob_replace(
            &before_docs,
            &request.json_docs,
            &transcript_blobs,
        )?;
        let visual_plan = engine::plan_scoped_visual_media_replace(
            request,
            &before_docs,
            &visual_blobs,
            capacity,
        )?;

        let owners = engine::scoped_visual_media_owners(&request.scope, &before_docs)?;
        let mut old_blobs = Vec::with_capacity(owners.len());
        let mut remaining = capacity.blob_max_bytes;
        for (key, owner) in &owners {
            let length = view.blob_len(PERCEPTION_MEDIA_NAMESPACE, key)?;
            if length.is_none_or(|len| len > remaining || len != owner.byte_len) {
                return Err(Error::config(
                    "store_scoped_visual_media",
                    "old media is absent or exceeds pinned import budget",
                ));
            }
            let value = view.read_old_visual_blob(key)?.ok_or_else(|| {
                Error::config("store_scoped_visual_media", "old media owner has no blob")
            })?;
            remaining = remaining.saturating_sub(value.len());
            old_blobs.push(StoreSnapshotBlob {
                namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                key: key.clone(),
                value,
            });
        }
        engine::validate_scoped_visual_media_blobs(&owners, &old_blobs, capacity)?;

        for blob in &visual_blobs {
            if !visual_plan.deleted_keys.contains(&blob.key)
                && view.blob_exists(PERCEPTION_MEDIA_NAMESPACE, &blob.key)?
            {
                return Err(Error::config(
                    "store_scoped_visual_media",
                    "new media key is owned outside the replaced projection",
                ));
            }
        }
        for blob in &transcript_blobs {
            if !tx_blob_plan.deleted_keys.contains(&blob.key)
                && view.blob_exists(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &blob.key)?
            {
                return Err(Error::config(
                    "store_scoped_transcript_blob",
                    "new transcript blob key is owned outside the replaced projection",
                ));
            }
        }

        let mut deleted = Vec::with_capacity(
            visual_plan
                .deleted_keys
                .len()
                .saturating_add(tx_blob_plan.deleted_keys.len()),
        );
        for key in visual_plan.deleted_keys {
            deleted.push((PERCEPTION_MEDIA_NAMESPACE.to_string(), key));
        }
        for key in tx_blob_plan.deleted_keys {
            deleted.push((CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(), key));
        }
        (deleted, blobs.to_vec())
    } else {
        let tx_blob_plan = unified_transcript::plan_scoped_transcript_blob_replace(
            &before_docs,
            &request.json_docs,
            &[],
        )?;
        if !tx_blob_plan.deleted_keys.is_empty() {
            return Err(Error::config(
                "store_scoped_transcript_blob",
                "plain scoped projection replace cannot drop existing transcript blobs",
            ));
        }
        (Vec::new(), Vec::new())
    };

    for doc in &request.json_docs {
        let address = (doc.namespace.clone(), doc.key.clone());
        if !deleted_json.contains(&address) && view.json_exists(&doc.namespace, &doc.key)? {
            return Err(Error::config(
                "store_scoped_projection",
                format!(
                    "replacement address {}/{} is owned by another projection scope",
                    doc.namespace, doc.key
                ),
            ));
        }
    }

    let mut seen_incoming_event_ids = BTreeSet::new();
    for event in request.events.iter().chain(&source_closure.events) {
        if !seen_incoming_event_ids.insert(event.event_id.as_str())
            || (!deleted_event_ids.contains(&event.event_id)
                && view.event_id_exists(&event.event_id)?)
        {
            return Err(Error::config(
                "store_scoped_projection",
                "replacement would create a duplicate event id",
            ));
        }
    }

    if let Some(pre) = view.whole_store_pre_usage() {
        let mut removed_blob_entries = 0usize;
        let mut removed_blob_bytes = 0usize;
        for (namespace, key) in &deleted_blobs {
            if let Some(len) = view.blob_len(namespace, key)? {
                removed_blob_entries = removed_blob_entries.saturating_add(1);
                removed_blob_bytes = removed_blob_bytes.saturating_add(len);
            }
        }
        let incoming_json_addrs = request
            .json_docs
            .iter()
            .map(|doc: &StoreSnapshotJsonDoc| (doc.namespace.as_str(), doc.key.as_str()))
            .collect::<BTreeSet<_>>();
        let source_closure_added_entries = source_closure
            .documents
            .iter()
            .filter(|doc| {
                let addr = (doc.namespace.clone(), doc.key.clone());
                !incoming_json_addrs.contains(&(doc.namespace.as_str(), doc.key.as_str()))
                    && (deleted_json.contains(&addr)
                        || source_closure.before.get(&addr).is_none_or(Option::is_none))
            })
            .count();
        let next_entries = pre
            .kv_entries
            .saturating_sub(deleted_json.len())
            .saturating_sub(removed_blob_entries)
            .saturating_add(request.json_docs.len())
            .saturating_add(source_closure_added_entries)
            .saturating_add(incoming_blobs.len());
        let retained_blob_bytes = pre.blob_bytes.saturating_sub(removed_blob_bytes);
        let next_events = pre
            .event_count
            .saturating_sub(deleted_event_ids.len())
            .saturating_add(request.events.len())
            .saturating_add(source_closure.events.len());
        validate_scoped_projection_post_image(
            admission,
            request,
            next_entries,
            [retained_blob_bytes],
            incoming_blobs.iter().map(|blob| blob.value.len()),
            next_events,
        )?;
    }

    Ok(ScopedProjectionReplacePlan {
        deleted_json,
        deleted_event_ids,
        deleted_blobs,
        incoming_blobs,
        source_closure,
    })
}
