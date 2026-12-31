//! Scoped `ContinuityCapsuleStore` adapter and capsule mutation planners over `MemoryStorage`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::json::{from_value_ref, to_value};
use bm_core::memory::{
    plan_continuity_capsules, sort_continuity_capsules_by_recency, ContinuityCapsule,
    ContinuityCapsuleChanges, ContinuityCapsuleDraft, ContinuityCapsuleStore,
    ContinuityCapsuleWriteOutcome, MAX_CONTINUITY_CAPSULES,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure;
pub(crate) use crate::runtime::recall_store::index::continuity_capsule_owner_prefix;
use crate::runtime::recall_store::index::{
    ContinuityCapsuleScopeIndex, RecallIndexAddress, RecallIndexAddressKind, TypedRecallIndex,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

use super::task_stores::{append_write_events_for_mutations, load_typed_index_in_snapshot};
use super::{next_event_id, push_exact_json_precondition, ScopedStoragePlatform};

const CAPSULE_NAMESPACE: &str = "continuity_capsule";
const CAPSULE_STAGE: &str = "continuity_capsule_scope_index";

/// Physical mutations and optimistic preconditions assembled before a governed commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScopedOwnerMutationPlan {
    pub(crate) mutations: Vec<Mutation>,
    pub(crate) preconditions: Vec<Precondition>,
}

impl ScopedOwnerMutationPlan {
    pub(crate) fn into_parts(self) -> (Vec<Mutation>, Vec<Precondition>) {
        (self.mutations, self.preconditions)
    }
}

pub(crate) fn continuity_capsule_owner_key(space: &str, subject: &str, capsule_id: &str) -> String {
    format!(
        "{}{capsule_id}",
        continuity_capsule_owner_prefix(space, subject)
    )
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StoredContinuityCapsule {
    pub(crate) memory_space_id: String,
    pub(crate) mounted_subject_id: String,
    #[serde(flatten)]
    pub(crate) capsule: ContinuityCapsule,
}

impl StoredContinuityCapsule {
    pub(crate) fn validate_index_entry(
        &self,
        owner_key: &str,
        index: &ContinuityCapsuleScopeIndex,
        entry: &RecallIndexAddress,
    ) -> Result<()> {
        if self.memory_space_id != index.memory_space_id
            || self.mounted_subject_id != index.mounted_subject_id
            || self.capsule.scope_kind.label() != index.scope_kind
            || self.capsule.scope_id != index.scope_id
            || entry.kind != RecallIndexAddressKind::Json
            || entry.namespace != CAPSULE_NAMESPACE
            || entry.key != owner_key
            || entry.updated_at != self.capsule.updated_at
        {
            return Err(Error::config(
                CAPSULE_STAGE,
                "index entry does not belong to its capsule scope",
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_key(&self, key: &str) -> Result<()> {
        if [&self.memory_space_id, &self.mounted_subject_id]
            .into_iter()
            .any(|field| field.is_empty() || field.trim() != field)
            || continuity_capsule_owner_key(
                &self.memory_space_id,
                &self.mounted_subject_id,
                &self.capsule.capsule_id,
            ) != key
        {
            return Err(Error::config(
                CAPSULE_STAGE,
                "capsule physical owner does not match its key",
            ));
        }
        self.capsule.validate_key(&self.capsule.capsule_id)
    }

    pub(crate) fn decode(key: &str, value: &Value) -> Result<Self> {
        let row: Self = from_value_ref(value)
            .map_err(|error| Error::config(CAPSULE_STAGE, error.to_string()))?;
        row.validate_key(key)?;
        Ok(row)
    }

    fn into_owner_capsule(self, scope: &StoreEventScope) -> Result<ContinuityCapsule> {
        if self.memory_space_id != scope.memory_space_id
            || self.mounted_subject_id != scope.subject_id
        {
            return Err(Error::config(
                CAPSULE_STAGE,
                "capsule belongs to a different mounted owner",
            ));
        }
        Ok(self.capsule)
    }
}

pub(crate) fn validate_continuity_capsule_collection(
    json: &BTreeMap<(String, String), Value>,
) -> Result<()> {
    let namespace_rows = |namespace: &'static str| {
        json.range((namespace.to_owned(), String::new())..)
            .take_while(move |((ns, _), _)| ns == namespace)
    };
    let mut counts = BTreeMap::<(String, String), usize>::new();
    for ((_, key), value) in namespace_rows(ContinuityCapsuleScopeIndex::NAMESPACE) {
        let index: ContinuityCapsuleScopeIndex = from_value_ref(value)
            .map_err(|error| Error::config(CAPSULE_STAGE, error.to_string()))?;
        if index.physical_key != *key || index.entries.is_empty() {
            return Err(Error::config(
                CAPSULE_STAGE,
                "capsule scope index has an invalid key or no owners",
            ));
        }
        let count = counts
            .entry((
                index.memory_space_id.clone(),
                index.mounted_subject_id.clone(),
            ))
            .or_default();
        *count += index.entries.len();
        if *count > MAX_CONTINUITY_CAPSULES {
            return Err(Error::config(
                CAPSULE_STAGE,
                "mounted owner exceeds its capsule limit",
            ));
        }
    }
    if counts.values().sum::<usize>() != namespace_rows(CAPSULE_NAMESPACE).count() {
        return Err(Error::config(
            CAPSULE_STAGE,
            "capsule has no scope index entry",
        ));
    }
    Ok(())
}

fn extract_capsule_owner_prefix(key: &str) -> Option<&str> {
    if key.len() >= 49
        && key.as_bytes()[48] == b':'
        && key[..48]
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        Some(&key[..49])
    } else {
        None
    }
}

/// Validates post-image continuity capsule collection invariants strictly for the affected
/// `(memory_space_id, mounted_subject_id)` owner prefixes (zero cross-subject scans).
pub(crate) fn validate_continuity_capsule_collection_in_batch(
    snap: &dyn StorageSnapshot,
    batch: &WriteBatch,
) -> Result<()> {
    let mut touched = false;
    let mut affected_prefixes = BTreeSet::<String>::new();
    for m in &batch.mutations {
        let (namespace, key) = match m {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                (namespace.as_str(), key.as_str())
            }
            _ => continue,
        };
        if namespace != CAPSULE_NAMESPACE && namespace != ContinuityCapsuleScopeIndex::NAMESPACE {
            continue;
        }
        touched = true;
        if let Some(prefix) = extract_capsule_owner_prefix(key) {
            affected_prefixes.insert(prefix.to_string());
        }
    }
    if !touched {
        return Ok(());
    }

    let mut merged = BTreeMap::<(String, String), Value>::new();
    for prefix in &affected_prefixes {
        for ns in [CAPSULE_NAMESPACE, ContinuityCapsuleScopeIndex::NAMESPACE] {
            for (k, v) in snap.list_json_prefix(ns, prefix)? {
                merged.insert((ns.to_string(), k), v);
            }
        }
    }
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == CAPSULE_NAMESPACE
                || namespace == ContinuityCapsuleScopeIndex::NAMESPACE =>
            {
                merged.insert((namespace.clone(), key.clone()), value.clone());
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == CAPSULE_NAMESPACE
                    || namespace == ContinuityCapsuleScopeIndex::NAMESPACE =>
            {
                merged.remove(&(namespace.clone(), key.clone()));
            }
            _ => {}
        }
    }
    for ((ns, key), value) in &merged {
        if ns == CAPSULE_NAMESPACE {
            let _ = StoredContinuityCapsule::decode(key, value)?;
        } else if ns == ContinuityCapsuleScopeIndex::NAMESPACE {
            let idx: ContinuityCapsuleScopeIndex = from_value_ref(value)
                .map_err(|error| Error::config(CAPSULE_STAGE, error.to_string()))?;
            idx.validate()?;
            if idx.physical_key != *key {
                return Err(Error::config(
                    CAPSULE_STAGE,
                    "capsule scope index key mismatch",
                ));
            }
            for entry in &idx.entries {
                let cap_val = merged
                    .get(&(CAPSULE_NAMESPACE.to_string(), entry.key.clone()))
                    .ok_or_else(|| {
                        Error::config(CAPSULE_STAGE, "capsule scope index references missing row")
                    })?;
                let cap = StoredContinuityCapsule::decode(&entry.key, cap_val)?;
                cap.validate_index_entry(&entry.key, &idx, entry)?;
            }
        }
    }
    validate_continuity_capsule_collection(&merged)
}

type CapsuleScope = (&'static str, String);
type CapsuleRowEdit = (String, Option<(u64, Value)>);

struct PreviousRow {
    scope: CapsuleScope,
    value: Value,
}

struct CapsuleSnapshot {
    capsules: Vec<ContinuityCapsule>,
    rows: BTreeMap<String, PreviousRow>,
}

fn json_row_mutation(namespace: &str, key: String, value: Option<Value>) -> Mutation {
    match value {
        Some(value) => Mutation::PutJson {
            namespace: namespace.to_string(),
            key,
            value,
        },
        None => Mutation::DeleteJson {
            namespace: namespace.to_string(),
            key,
        },
    }
}

impl ScopedStoragePlatform {
    fn capsule_owner_prefix(&self) -> String {
        let scope = self.event_scope();
        continuity_capsule_owner_prefix(&scope.memory_space_id, &scope.subject_id)
    }

    fn read_capsule_snapshot_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
    ) -> Result<CapsuleSnapshot> {
        let prefix = self.capsule_owner_prefix();
        let keys = snap.list_json_keys_prefix_window(
            CAPSULE_NAMESPACE,
            &prefix,
            None,
            MAX_CONTINUITY_CAPSULES + 1,
        )?;
        if keys.len() > MAX_CONTINUITY_CAPSULES {
            return Err(Error::config(
                CAPSULE_STAGE,
                "mounted owner exceeds its capsule limit",
            ));
        }
        let values = snap.get_json_batch(CAPSULE_NAMESPACE, &keys)?;
        let mut snapshot = CapsuleSnapshot {
            capsules: Vec::with_capacity(keys.len()),
            rows: BTreeMap::new(),
        };
        for key in keys {
            let value = values
                .get(&key)
                .ok_or_else(|| Error::config(CAPSULE_STAGE, "enumerated capsule is missing"))?;
            let capsule = StoredContinuityCapsule::decode(&key, value)?
                .into_owner_capsule(self.event_scope())?;
            snapshot.rows.insert(
                key,
                PreviousRow {
                    scope: (capsule.scope_kind.label(), capsule.scope_id.clone()),
                    value: value.clone(),
                },
            );
            snapshot.capsules.push(capsule);
        }
        Ok(snapshot)
    }

    pub(crate) fn plan_continuity_capsule_changes(
        &self,
        changes: &[&ContinuityCapsuleChanges],
    ) -> Result<ScopedOwnerMutationPlan> {
        self.storage().with_snapshot(|snap| {
            let mut snapshot = self.read_capsule_snapshot_in_snapshot(snap)?;
            let mut touched = BTreeSet::new();
            for change in changes {
                change.apply_to(&mut snapshot.capsules)?;
                touched.extend(change.upserts.iter().map(|row| row.capsule_id.as_str()));
                touched.extend(change.removals.iter().map(String::as_str));
            }
            let upserts = snapshot
                .capsules
                .into_iter()
                .filter(|capsule| touched.remove(capsule.capsule_id.as_str()))
                .collect();
            let removals = touched.into_iter().map(str::to_owned).collect();
            self.build_capsule_mutations_in_snapshot(snap, snapshot.rows, upserts, removals)
        })
    }

    pub(crate) fn plan_erase_capsules(&self) -> Result<(usize, ScopedOwnerMutationPlan)> {
        self.storage().with_snapshot(|snap| {
            let CapsuleSnapshot { rows, capsules } =
                self.read_capsule_snapshot_in_snapshot(snap)?;
            let count = capsules.len();
            let removals = capsules.into_iter().map(|c| c.capsule_id).collect();
            let plan =
                self.build_capsule_mutations_in_snapshot(snap, rows, Vec::new(), removals)?;
            Ok((count, plan))
        })
    }

    fn build_capsule_mutations_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
        rows: BTreeMap<String, PreviousRow>,
        upserts: Vec<ContinuityCapsule>,
        removals: Vec<String>,
    ) -> Result<ScopedOwnerMutationPlan> {
        let mut plan = ScopedOwnerMutationPlan::default();
        let prefix = self.capsule_owner_prefix();
        plan.preconditions.push(Precondition::JsonPrefixCount {
            namespace: CAPSULE_NAMESPACE.into(),
            prefix: prefix.clone(),
            expected_count: rows.len(),
        });
        let owner = self.event_scope();
        let mut scopes = BTreeMap::<CapsuleScope, Vec<CapsuleRowEdit>>::new();
        for capsule in upserts {
            let key = format!("{prefix}{}", capsule.capsule_id);
            let before = rows.get(&key);
            let scope = (capsule.scope_kind.label(), capsule.scope_id.clone());
            let updated_at = capsule.updated_at;
            let value = to_value(StoredContinuityCapsule {
                memory_space_id: owner.memory_space_id.clone(),
                mounted_subject_id: owner.subject_id.clone(),
                capsule,
            })
            .map_err(|error| Error::config(CAPSULE_STAGE, error.to_string()))?;
            if before.is_some_and(|row| row.value == value) {
                continue;
            }
            if before.is_none() {
                plan.preconditions.push(Precondition::JsonAbsent {
                    namespace: CAPSULE_NAMESPACE.into(),
                    key: key.clone(),
                });
            }
            scopes
                .entry(scope)
                .or_default()
                .push((key, Some((updated_at, value))));
        }
        for id in removals {
            let key = format!("{prefix}{id}");
            if let Some(before) = rows.get(&key) {
                scopes
                    .entry(before.scope.clone())
                    .or_default()
                    .push((key, None));
            }
        }
        for (scope, edits) in scopes {
            self.append_capsule_scope_mutations_in_snapshot(snap, &mut plan, &rows, &scope, edits)?;
        }
        for (key, row) in rows {
            push_exact_json_precondition(
                &mut plan.preconditions,
                CAPSULE_NAMESPACE,
                &key,
                Some(row.value),
            )?;
        }
        Ok(plan)
    }

    fn append_capsule_scope_mutations_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
        plan: &mut ScopedOwnerMutationPlan,
        rows: &BTreeMap<String, PreviousRow>,
        scope: &CapsuleScope,
        edits: Vec<CapsuleRowEdit>,
    ) -> Result<()> {
        let owner = self.event_scope();
        let key = ContinuityCapsuleScopeIndex::key(
            &owner.memory_space_id,
            &owner.subject_id,
            scope.0,
            &scope.1,
        )?;
        let (previous, before) =
            load_typed_index_in_snapshot::<ContinuityCapsuleScopeIndex>(snap, &key)?;
        let revision = previous
            .as_ref()
            .map_or(1, |index| index.revision.saturating_add(1));
        let previous_entries = previous.map_or_else(Vec::new, |index| index.entries);
        let old_keys = rows
            .iter()
            .filter(|(_, row)| &row.scope == scope)
            .map(|(key, _)| (RecallIndexAddressKind::Json, CAPSULE_NAMESPACE, key));
        if !old_keys.eq(previous_entries
            .iter()
            .map(|entry| (entry.kind, entry.namespace.as_str(), &entry.key)))
        {
            return Err(Error::conflict(
                CAPSULE_STAGE,
                "capsule owners and scope index disagree",
            ));
        }
        let mut entries = previous_entries
            .into_iter()
            .map(|entry| (entry.key.clone(), entry))
            .collect::<BTreeMap<_, _>>();
        for (row_key, post_image) in edits {
            let prior = entries.remove(&row_key);
            let value = if let Some((updated_at, value)) = post_image {
                let entry_revision = prior.map_or(1, |entry| entry.revision.saturating_add(1));
                let address = RecallIndexAddress::json(
                    CAPSULE_NAMESPACE,
                    &row_key,
                    entry_revision,
                    updated_at,
                    &value,
                )?;
                entries.insert(row_key.clone(), address);
                Some(value)
            } else {
                None
            };
            plan.mutations
                .push(json_row_mutation(CAPSULE_NAMESPACE, row_key, value));
        }
        let post_image = if entries.is_empty() {
            None
        } else {
            let index = ContinuityCapsuleScopeIndex::build(
                revision,
                &owner.memory_space_id,
                &owner.subject_id,
                scope.0,
                &scope.1,
                entries.into_values(),
            )?;
            Some(to_value(index).map_err(|error| Error::config(CAPSULE_STAGE, error.to_string()))?)
        };
        push_exact_json_precondition(
            &mut plan.preconditions,
            ContinuityCapsuleScopeIndex::NAMESPACE,
            &key,
            before,
        )?;
        plan.mutations.push(json_row_mutation(
            ContinuityCapsuleScopeIndex::NAMESPACE,
            key,
            post_image,
        ));
        Ok(())
    }
}

impl ContinuityCapsuleStore for ScopedStoragePlatform {
    fn upsert_many(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> Result<ContinuityCapsuleWriteOutcome> {
        let _guard = self.lock_transaction("continuity_capsule_scope_index_upsert")?;
        let (outcome, batch) = self.storage().with_snapshot(|snap| {
            let snapshot = self.read_capsule_snapshot_in_snapshot(snap)?;
            let (changes, outcome) =
                plan_continuity_capsules(&snapshot.capsules, drafts, now_secs)?;
            if changes.upserts.is_empty() && changes.removals.is_empty() {
                return Ok((outcome, None));
            }
            let plan = self.build_capsule_mutations_in_snapshot(
                snap,
                snapshot.rows,
                changes.upserts,
                changes.removals,
            )?;
            let mut scope = self.event_scope().clone();
            if let Some(first) = drafts.first().filter(|first| {
                drafts.iter().all(|draft| {
                    draft.source_channel == first.source_channel
                        && draft.source_chat_id == first.source_chat_id
                })
            }) {
                scope.channel.clone_from(&first.source_channel);
                scope.chat_id.clone_from(&first.source_chat_id);
            }
            let mut batch = WriteBatch::new(next_event_id("tx-capsule"));
            batch.preconditions = plan.preconditions;
            batch.mutations = plan.mutations;
            if !batch.mutations.is_empty() {
                append_recall_owner_scope_binding_closure(
                    snap,
                    &scope.memory_space_id,
                    &scope.subject_id,
                    &mut batch,
                )?;
            }
            append_write_events_for_mutations(
                &mut batch.mutations,
                &batch.preconditions,
                &scope,
                now_secs.max(1),
            )?;
            Ok((outcome, Some(batch)))
        })?;
        if let Some(batch) = batch {
            self.storage().commit(batch)?;
        }
        Ok(outcome)
    }

    fn get(&self, capsule_id: &str) -> Result<Option<ContinuityCapsule>> {
        let scope = self.event_scope();
        let key =
            continuity_capsule_owner_key(&scope.memory_space_id, &scope.subject_id, capsule_id);
        self.storage()
            .get_json(CAPSULE_NAMESPACE, &key)?
            .map(|value| StoredContinuityCapsule::decode(&key, &value)?.into_owner_capsule(scope))
            .transpose()
    }

    fn list(&self, limit: usize) -> Result<Vec<ContinuityCapsule>> {
        let mut capsules = self
            .storage()
            .with_snapshot(|snap| self.read_capsule_snapshot_in_snapshot(snap))?
            .capsules;
        sort_continuity_capsules_by_recency(&mut capsules);
        capsules.truncate(limit);
        Ok(capsules)
    }

    fn count(&self) -> Result<usize> {
        let prefix = self.capsule_owner_prefix();
        self.storage().with_snapshot(|snap| {
            let keys = snap.list_json_keys_prefix_window(
                CAPSULE_NAMESPACE,
                &prefix,
                None,
                MAX_CONTINUITY_CAPSULES + 1,
            )?;
            if keys.len() > MAX_CONTINUITY_CAPSULES {
                return Err(Error::config(
                    CAPSULE_STAGE,
                    "mounted owner exceeds its capsule limit",
                ));
            }
            Ok(keys.len())
        })
    }
}
