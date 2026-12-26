#![allow(dead_code)]
use std::collections::BTreeMap;

use bm_core::{Error, Result};

use super::super::transaction::BackendTransactionState;
use crate::{StoreEventScope, StoreJsonPrecondition, StoreMutation, StoreMutationBatch};

pub(super) fn is_graph_namespace(namespace: &str) -> bool {
    namespace.starts_with("memory_graph_")
}

fn is_facet_namespace(namespace: &str) -> bool {
    matches!(namespace, "memory_facet_indexes" | "memory_facet_postings")
}

pub(super) fn graph_effect_event_scope(
    batch_scope: &StoreEventScope,
    _namespace: &str,
    _key: &str,
    _graph_scopes: &[(String, String, String)],
) -> StoreEventScope {
    batch_scope.clone()
}

pub(super) fn graph_transaction_scopes(
    _batch: &StoreMutationBatch,
    _preconditions: &[StoreJsonPrecondition],
) -> Result<Vec<(String, String, String)>> {
    Err(Error::config_code(
        "memory_graph_store",
        "unsupported_plane_on_esp",
    ))
}

pub(super) fn validate_graph_manifest_closure(
    batch: &StoreMutationBatch,
    _preconditions: &[StoreJsonPrecondition],
) -> Result<()> {
    if batch.mutations.iter().any(|m| match m {
        StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. } => {
            is_graph_namespace(namespace)
        }
        _ => false,
    }) {
        return Err(Error::config_code(
            "memory_graph_store",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(())
}

pub(super) fn validate_governed_owner_facet_closure(
    batch: &StoreMutationBatch,
    _preconditions: &[StoreJsonPrecondition],
) -> Result<()> {
    if batch.mutations.iter().any(|m| match m {
        StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. } => {
            is_facet_namespace(namespace)
        }
        _ => false,
    }) {
        return Err(Error::config_code(
            "memory_facet_store",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(())
}

pub(super) fn validate_facet_post_image(
    batch: &StoreMutationBatch,
    _before: &BackendTransactionState,
    _after: &BackendTransactionState,
) -> Result<()> {
    validate_governed_owner_facet_closure(batch, &[])
}

pub(super) fn validate_facet_post_image_in_tx(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    _tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<()> {
    validate_facet_post_image(batch, before, after)
}

pub(super) fn validate_graph_post_image(
    batch: &StoreMutationBatch,
    _before: &BackendTransactionState,
    _after: &BackendTransactionState,
    _graph_repair_authorized: bool,
) -> Result<()> {
    validate_graph_manifest_closure(batch, &[])
}

pub(super) fn validate_graph_post_image_in_tx(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    graph_repair_authorized: bool,
    _tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<()> {
    validate_graph_post_image(batch, before, after, graph_repair_authorized)
}

pub(super) fn validate_complete_snapshot_facet_graph_closure(
    snapshot_json: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    if snapshot_json
        .keys()
        .any(|(ns, _)| is_graph_namespace(ns) || is_facet_namespace(ns))
    {
        return Err(Error::config_code(
            "store_snapshot_import",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(())
}

pub(super) fn append_thick_long_term_source_dependencies(
    _namespace: &str,
    _value: &serde_json::Value,
    _expand_all_facet_postings: bool,
    _reads: &mut Vec<(String, String)>,
) -> Result<bool> {
    Ok(false)
}

pub(super) fn append_thick_transaction_dependency_reads(
    _batch: &StoreMutationBatch,
    _namespace: &str,
    _value: &serde_json::Value,
    _reads: &mut std::collections::BTreeSet<(String, String)>,
) -> Result<bool> {
    Ok(false)
}
