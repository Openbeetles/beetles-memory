use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{GovernedOwnerRevisionRef, LONG_TERM_CONTROL_REVISION_NAMESPACE};
use bm_core::Result;
use serde_json::Value;

use super::{
    enforce_logical_key_budget, serialized_json_len, store_budget_error, BackendTransactionState,
    StoreCapacityBudget, StoreEngineMutation, StoreTransactionRequest,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DependencyExpandPhase {
    Core,
    Graph,
    PersonaTurnItems,
}

fn enqueue_address(
    capacity: StoreCapacityBudget,
    visited: &BTreeSet<(String, String)>,
    pending: &mut BTreeSet<(String, String)>,
    address: (String, String),
) -> Result<()> {
    if !visited.contains(&address) && !pending.contains(&address) {
        if visited.len().saturating_add(pending.len()) >= capacity.kv_max_entries {
            return Err(store_budget_error(
                "Soul dependency read-set exceeds address budget",
            ));
        }
        enforce_logical_key_budget(capacity, &address.0, &address.1, "memory_write_transaction")?;
        pending.insert(address);
    }
    Ok(())
}

/// Complete the known-key Soul/source read graph under the backend's lock.
/// Both old and proposed values are roots: deleting/replacing a source must
/// still discover its previous dependents. Missing reads are visited once and
/// remain missing for post-image validation; no fallback or namespace scan.
pub(crate) fn expand_owner_transaction_dependencies(
    request: &StoreTransactionRequest,
    capacity: StoreCapacityBudget,
    touched: &mut BackendTransactionState,
    mut page: impl FnMut(&str, &str, &str, usize) -> Result<Vec<String>>,
    mut read_json: impl FnMut(&str, &str, usize) -> Result<Option<Value>>,
) -> Result<()> {
    use super::super::platform::withdrawal::Withdrawal;

    #[allow(clippy::too_many_arguments)]
    fn enqueue(
        withdrawal: &mut Withdrawal<'_>,
        terminal_lt_refs: &mut BTreeSet<(String, String, GovernedOwnerRevisionRef)>,
        seen_lt_scope_keys_by_pred: &mut BTreeMap<
            (String, String, GovernedOwnerRevisionRef),
            Vec<String>,
        >,
        namespace: &str,
        value: &Value,
        capacity: StoreCapacityBudget,
        visited: &BTreeSet<(String, String)>,
        pending: &mut BTreeSet<(String, String)>,
    ) -> Result<()> {
        if serialized_json_len(value)? > capacity.snapshot_max_bytes {
            return Err(store_budget_error(
                "Soul dependency document exceeds byte budget",
            ));
        }
        let mut emit =
            |address: (String, String)| enqueue_address(capacity, visited, pending, address);
        let (lt_addresses, decoded_lt_head, decoded_lt_scope) =
            super::super::platform::long_term_source_dependency_addresses_with_decoded(
                namespace, value, withdrawal,
            )?;
        for address in lt_addresses {
            emit(address)?;
        }
        for address in
            super::super::perception::perception_transaction_dependency_addresses(namespace, value)?
        {
            emit(address)?;
        }
        super::super::subject_soul::subject_soul_transaction_dependencies(
            namespace, value, &mut emit,
        )?;
        let node =
            super::super::procedural_feedback::procedural_dependency_node(namespace, value, false)?;
        for address in node.addresses {
            emit(address)?;
        }
        if let Some(head) = decoded_lt_head {
            let predecessors = if withdrawal.current_only() {
                head.terminal_transition_ref.clone().into_iter().collect()
            } else {
                super::super::platform::long_term_head_transition_predecessors(&head)?
            };
            for predecessor_ref in predecessors {
                let key = (
                    head.memory_space_id.clone(),
                    head.factual_owner_id.clone(),
                    predecessor_ref,
                );
                if terminal_lt_refs.insert(key.clone()) {
                    if let Some(control_keys) = seen_lt_scope_keys_by_pred.get(&key) {
                        for control_key in control_keys {
                            emit((
                                LONG_TERM_CONTROL_REVISION_NAMESPACE.into(),
                                control_key.clone(),
                            ))?;
                        }
                    }
                }
            }
        } else if let Some(scope) = decoded_lt_scope {
            let mut first_per_pred = BTreeSet::new();
            for binding in &scope.transition_bindings {
                if !first_per_pred.insert(&binding.predecessor) {
                    continue;
                }
                let key = (
                    scope.memory_space_id.clone(),
                    scope.factual_owner_id.clone(),
                    binding.predecessor.clone(),
                );
                if terminal_lt_refs.contains(&key) {
                    emit((
                        LONG_TERM_CONTROL_REVISION_NAMESPACE.into(),
                        binding.control_revision_physical_key.clone(),
                    ))?;
                }
                seen_lt_scope_keys_by_pred
                    .entry(key)
                    .or_default()
                    .push(binding.control_revision_physical_key.clone());
            }
        }
        Ok(())
    }

    let mut withdrawal = Withdrawal::new(request);
    let mut terminal_lt_refs = BTreeSet::new();
    let mut seen_lt_scope_keys_by_pred = BTreeMap::new();
    let mut visited = request.read_set().json.clone();
    visited.extend(touched.json.keys().cloned());
    let mut bytes = touched.json.values().try_fold(0usize, |total, value| {
        total
            .checked_add(serialized_json_len(value)?)
            .ok_or_else(|| store_budget_error("Soul dependency read bytes overflow"))
    })?;
    if visited.len() > capacity.kv_max_entries || bytes > capacity.snapshot_max_bytes {
        return Err(store_budget_error(
            "initial transaction read-set exceeds operation budget",
        ));
    }
    let mut pending = BTreeSet::new();
    for ((namespace, _), value) in &touched.json {
        enqueue(
            &mut withdrawal,
            &mut terminal_lt_refs,
            &mut seen_lt_scope_keys_by_pred,
            namespace,
            value,
            capacity,
            &visited,
            &mut pending,
        )?;
    }
    for mutation in &request.mutations {
        if let StoreEngineMutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            enqueue(
                &mut withdrawal,
                &mut terminal_lt_refs,
                &mut seen_lt_scope_keys_by_pred,
                namespace,
                value,
                capacity,
                &visited,
                &mut pending,
            )?;
        }
    }
    // First resolve factual material under the same fence, then its graph consumers,
    // and finally stream transcript items on demand only for TurnPersonaEvidence turns.
    for phase in [
        DependencyExpandPhase::Core,
        DependencyExpandPhase::Graph,
        DependencyExpandPhase::PersonaTurnItems,
    ] {
        match phase {
            DependencyExpandPhase::Core => {}
            DependencyExpandPhase::Graph => {
                withdrawal.enqueue_graph_scopes(
                    capacity,
                    &visited,
                    &mut pending,
                    &mut page,
                    &mut read_json,
                )?;
            }
            DependencyExpandPhase::PersonaTurnItems => {
                let mut emit = |address: (String, String)| {
                    enqueue_address(capacity, &visited, &mut pending, address)
                };
                super::super::subject_soul::emit_subject_soul_persona_item_addresses_for_tx(
                    &touched.json,
                    &request.mutations,
                    &mut emit,
                )?;
            }
        }
        while let Some(address) = pending.pop_first() {
            if !visited.insert(address.clone()) {
                continue;
            }
            if visited.len() > capacity.kv_max_entries || bytes > capacity.snapshot_max_bytes {
                return Err(store_budget_error(
                    "Soul dependency read-set exceeds operation budget",
                ));
            }
            let (namespace, key) = &address;
            enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
            if let Some(value) = read_json(namespace, key, capacity.snapshot_max_bytes - bytes)? {
                bytes = bytes
                    .checked_add(serialized_json_len(&value)?)
                    .ok_or_else(|| store_budget_error("Soul dependency read bytes overflow"))?;
                if bytes > capacity.snapshot_max_bytes {
                    return Err(store_budget_error(
                        "Soul dependency read-set exceeds byte budget",
                    ));
                }
                if phase != DependencyExpandPhase::PersonaTurnItems {
                    enqueue(
                        &mut withdrawal,
                        &mut terminal_lt_refs,
                        &mut seen_lt_scope_keys_by_pred,
                        namespace,
                        &value,
                        capacity,
                        &visited,
                        &mut pending,
                    )?;
                }
                touched.json.insert(address, value);
            }
        }
    }
    Ok(())
}
