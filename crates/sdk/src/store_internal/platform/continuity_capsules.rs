use super::*;
use crate::store_internal::transaction::{read_json_known_keys_exact, StoreImmutableReadSession};
use bm_core::compact_runtime::json::{from_value_ref, to_value};
use serde_json::Value;

const NAMESPACE: &str = "continuity_capsule";
const STAGE: &str = "continuity_capsule_scope_index";

pub(crate) fn continuity_capsule_owner_prefix(space: &str, subject: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"beetle_memory_continuity_capsule_owner_v1");
    for component in [space, subject] {
        hash.update((component.len() as u64).to_be_bytes());
        hash.update(component.as_bytes());
    }
    // 192 位主体摘要和完整 Core ID 可以放进最小 128 字节的键预算。
    let digest = format!("{:x}", hash.finalize());
    format!("{}:", &digest[..48])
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
    #[cfg(test)]
    pub(crate) fn owner_key(&self) -> String {
        continuity_capsule_owner_key(
            &self.memory_space_id,
            &self.mounted_subject_id,
            &self.capsule.capsule_id,
        )
    }

    pub(crate) fn scope_index_key(&self) -> Result<String> {
        ContinuityCapsuleScopeIndex::key(
            &self.memory_space_id,
            &self.mounted_subject_id,
            self.capsule.scope_kind.label(),
            &self.capsule.scope_id,
        )
    }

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
            || entry.namespace != NAMESPACE
            || entry.key != owner_key
            || entry.updated_at != self.capsule.updated_at
        {
            return Err(Error::config(
                STAGE,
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
                STAGE,
                "capsule physical owner does not match its key",
            ));
        }
        self.capsule.validate_key(&self.capsule.capsule_id)
    }

    pub(crate) fn decode(key: &str, value: &Value) -> Result<Self> {
        let row: Self =
            from_value_ref(value).map_err(|error| Error::config(STAGE, error.to_string()))?;
        row.validate_key(key)?;
        Ok(row)
    }

    fn into_owner_capsule(self, scope: &StoreEventScope) -> Result<ContinuityCapsule> {
        if self.memory_space_id != scope.memory_space_id
            || self.mounted_subject_id != scope.subject_id
        {
            return Err(Error::config(
                STAGE,
                "capsule belongs to a different mounted owner",
            ));
        }
        Ok(self.capsule)
    }
}

/// 索引校验保证每个条目指向其唯一作用域内的一条真实记录。
/// 比较条目总数和正文总数可以发现孤儿，也适用于多主体归档。
pub(crate) fn validate_continuity_capsule_collection(
    json: &BTreeMap<(String, String), Value>,
) -> Result<()> {
    let namespace_rows = |namespace: &'static str| {
        json.range((namespace.to_owned(), String::new())..)
            .take_while(move |((ns, _), _)| ns == namespace)
    };
    let mut counts = BTreeMap::<(String, String), usize>::new();
    for ((_, key), value) in namespace_rows(ContinuityCapsuleScopeIndex::NAMESPACE) {
        let index: ContinuityCapsuleScopeIndex =
            from_value_ref(value).map_err(|error| Error::config(STAGE, error.to_string()))?;
        if index.physical_key != *key || index.entries.is_empty() {
            return Err(Error::config(
                STAGE,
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
                STAGE,
                "mounted owner exceeds its capsule limit",
            ));
        }
    }
    if counts.values().sum::<usize>() != namespace_rows(NAMESPACE).count() {
        return Err(Error::config(STAGE, "capsule has no scope index entry"));
    }
    Ok(())
}

pub(super) fn capsule_scope_index_entries(
    batch: &StoreMutationBatch,
    key: &str,
    before: Option<serde_json::Value>,
    after: Option<&serde_json::Value>,
) -> Result<Vec<RecallIndexAddress>> {
    const STAGE: &str = "recall_index_mutation_closure";
    let decode = |value| {
        let index = decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(key, value)?;
        if index.memory_space_id != batch.scope.memory_space_id
            || index.mounted_subject_id != batch.scope.subject_id
            || index.entries.is_empty()
        {
            return Err(Error::config(
                STAGE,
                "capsule index requires its mounted owner and at least one entry",
            ));
        }
        Ok(index.entries)
    };
    let previous = before.map(decode).transpose()?;
    if after.is_none() && previous.is_none() {
        return Err(Error::config(
            STAGE,
            "removed capsule index has no prior scope",
        ));
    }
    let entries = after.cloned().map(decode).transpose()?.unwrap_or_default();
    for old in previous.into_iter().flatten() {
        if !entries.iter().any(|entry| entry.key == old.key)
            && !batch.mutations.iter().any(|change| matches!(change,
                StoreMutation::DeleteJson { namespace, key, .. } if namespace == "continuity_capsule" && key == &old.key))
        {
            return Err(Error::config(STAGE, "removing a capsule index entry requires deleting its owner in the same transaction"));
        }
    }
    Ok(entries)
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

fn json_mutation(namespace: &str, key: String, value: Option<Value>) -> StoreMutation {
    match value {
        Some(value) => StoreMutation::PutJson {
            namespace: namespace.into(),
            record_key: key.clone(),
            key,
            value,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: namespace.into(),
        },
        None => StoreMutation::DeleteJson {
            namespace: namespace.into(),
            record_key: key.clone(),
            key,
            event_kind: MemoryStoreEventKind::MemoryDelete,
            plane: namespace.into(),
        },
    }
}

impl StorePlatform {
    fn capsule_owner_prefix(&self) -> String {
        let scope = &self.config.event_scope;
        continuity_capsule_owner_prefix(&scope.memory_space_id, &scope.subject_id)
    }

    fn capsule_keys(&self, session: &mut dyn StoreImmutableReadSession) -> Result<Vec<String>> {
        let keys = session.json_keys_with_prefix(
            NAMESPACE,
            &self.capsule_owner_prefix(),
            "",
            MAX_CONTINUITY_CAPSULES + 1,
        )?;
        if keys.len() > MAX_CONTINUITY_CAPSULES {
            return Err(Error::config(
                STAGE,
                "mounted owner exceeds its capsule limit",
            ));
        }
        Ok(keys)
    }

    fn read_capsules(
        &self,
        mut accept: impl FnMut(String, Value, ContinuityCapsule),
    ) -> Result<()> {
        let mut session = self.engine.open_immutable_read_session(self.capacity)?;
        let keys = self.capsule_keys(session.as_mut())?;
        let addresses = keys
            .into_iter()
            .map(|key| (NAMESPACE.to_owned(), key))
            .collect::<Vec<_>>();
        for row in read_json_known_keys_exact(session.as_mut(), &addresses, STAGE)? {
            let value = row
                .value
                .ok_or_else(|| Error::config(STAGE, "enumerated capsule is missing"))?;
            let capsule = StoredContinuityCapsule::decode(&row.key, &value)?
                .into_owner_capsule(&self.config.event_scope)?;
            accept(row.key, value, capsule);
        }
        Ok(())
    }

    fn capsule_snapshot(&self) -> Result<CapsuleSnapshot> {
        let mut snapshot = CapsuleSnapshot {
            capsules: Vec::new(),
            rows: BTreeMap::new(),
        };
        self.read_capsules(|key, value, capsule| {
            snapshot.rows.insert(
                key,
                PreviousRow {
                    scope: (capsule.scope_kind.label(), capsule.scope_id.clone()),
                    value,
                },
            );
            snapshot.capsules.push(capsule);
        })?;
        Ok(snapshot)
    }

    pub(crate) fn plan_continuity_capsule_changes(
        &self,
        changes: &[&ContinuityCapsuleChanges],
    ) -> Result<StoreOwnerMutationPlan> {
        let mut snapshot = self.capsule_snapshot()?;
        let mut touched = BTreeSet::new();
        for change in changes {
            // 第一笔基于 Core 规划时看到的主体快照，后续每笔以上一笔应用后的状态为基线。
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
        self.capsule_mutations(snapshot.rows, upserts, removals)
    }

    pub(crate) fn plan_erase_capsules(&self) -> Result<(usize, StoreOwnerMutationPlan)> {
        let CapsuleSnapshot { rows, capsules } = self.capsule_snapshot()?;
        let count = capsules.len();
        let removals = capsules.into_iter().map(|c| c.capsule_id).collect();
        Ok((count, self.capsule_mutations(rows, Vec::new(), removals)?))
    }

    fn capsule_mutations(
        &self,
        rows: BTreeMap<String, PreviousRow>,
        upserts: Vec<ContinuityCapsule>,
        removals: Vec<String>,
    ) -> Result<StoreOwnerMutationPlan> {
        let mut plan = StoreOwnerMutationPlan::default();
        let prefix = self.capsule_owner_prefix();
        plan.preconditions.push(StoreJsonPrecondition::PrefixCount {
            namespace: NAMESPACE.into(),
            prefix: prefix.clone(),
            count: rows.len(),
        });
        let owner = &self.config.event_scope;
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
            .map_err(|error| Error::config(STAGE, error.to_string()))?;
            if before.is_some_and(|row| row.value == value) {
                continue;
            }
            if before.is_none() {
                plan.preconditions.push(StoreJsonPrecondition::Absent {
                    namespace: NAMESPACE.into(),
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
            self.append_capsule_scope_mutations(&mut plan, &rows, &scope, edits)?;
        }
        plan.preconditions
            .extend(
                rows.into_iter()
                    .map(|(key, row)| StoreJsonPrecondition::Exact {
                        namespace: NAMESPACE.into(),
                        key,
                        value: row.value,
                    }),
            );
        Ok(plan)
    }

    fn append_capsule_scope_mutations(
        &self,
        plan: &mut StoreOwnerMutationPlan,
        rows: &BTreeMap<String, PreviousRow>,
        scope: &CapsuleScope,
        edits: Vec<CapsuleRowEdit>,
    ) -> Result<()> {
        let owner = &self.config.event_scope;
        let key = ContinuityCapsuleScopeIndex::key(
            &owner.memory_space_id,
            &owner.subject_id,
            scope.0,
            &scope.1,
        )?;
        let (previous, before) =
            self.load_typed_recall_index::<ContinuityCapsuleScopeIndex>(&key)?;
        let revision = previous
            .as_ref()
            .map_or(1, |index| index.revision.saturating_add(1));
        let previous_entries = previous.map_or_else(Vec::new, |index| index.entries);
        let old_keys = rows
            .iter()
            .filter(|(_, row)| &row.scope == scope)
            .map(|(key, _)| (RecallIndexAddressKind::Json, NAMESPACE, key));
        if !old_keys.eq(previous_entries
            .iter()
            .map(|entry| (entry.kind, entry.namespace.as_str(), &entry.key)))
        {
            return Err(Error::conflict(
                STAGE,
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
                    NAMESPACE,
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
                .push(json_mutation(NAMESPACE, row_key, value));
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
            Some(to_value(index).map_err(|error| Error::config(STAGE, error.to_string()))?)
        };
        push_exact_json_precondition(
            &mut plan.preconditions,
            ContinuityCapsuleScopeIndex::NAMESPACE,
            &key,
            before,
        )?;
        plan.mutations.push(json_mutation(
            ContinuityCapsuleScopeIndex::NAMESPACE,
            key,
            post_image,
        ));
        Ok(())
    }
}

impl ContinuityCapsuleStore for StorePlatform {
    fn upsert_many(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> Result<ContinuityCapsuleWriteOutcome> {
        let _guard = self.lock_transaction("continuity_capsule_scope_index_upsert")?;
        let snapshot = self.capsule_snapshot()?;
        let (changes, outcome) = plan_continuity_capsules(&snapshot.capsules, drafts, now_secs)?;
        if !changes.upserts.is_empty() || !changes.removals.is_empty() {
            drop(snapshot.capsules);
            let plan = self.capsule_mutations(snapshot.rows, changes.upserts, changes.removals)?;
            let mut scope = self.recall_scope();
            if let Some(first) = drafts.first().filter(|first| {
                drafts.iter().all(|draft| {
                    draft.source_channel == first.source_channel
                        && draft.source_chat_id == first.source_chat_id
                })
            }) {
                scope.channel.clone_from(&first.source_channel);
                scope.chat_id.clone_from(&first.source_chat_id);
            }
            self.commit_recall_indexed_mutations_with_preconditions(
                "continuity_capsule.upsert",
                scope,
                plan.mutations,
                Vec::new(),
                plan.preconditions,
            )?;
        }
        Ok(outcome)
    }

    fn get(&self, capsule_id: &str) -> Result<Option<ContinuityCapsule>> {
        let scope = &self.config.event_scope;
        let key =
            continuity_capsule_owner_key(&scope.memory_space_id, &scope.subject_id, capsule_id);
        self.engine
            .get_json_value(NAMESPACE, &key)?
            .map(|value| StoredContinuityCapsule::decode(&key, &value)?.into_owner_capsule(scope))
            .transpose()
    }

    fn list(&self, limit: usize) -> Result<Vec<ContinuityCapsule>> {
        let mut capsules = Vec::new();
        self.read_capsules(|_, _, capsule| capsules.push(capsule))?;
        sort_continuity_capsules_by_recency(&mut capsules);
        capsules.truncate(limit);
        Ok(capsules)
    }

    fn count(&self) -> Result<usize> {
        let mut session = self.engine.open_immutable_read_session(self.capacity)?;
        self.capsule_keys(session.as_mut()).map(|keys| keys.len())
    }
}
