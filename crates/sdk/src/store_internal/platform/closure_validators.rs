#![allow(unused_imports)]
use super::*;

mod transcript_lifecycle;

pub(super) fn validate_derived_ref_matches_key(
    key: &ConversationKey,
    derived: &DerivedMemoryRef,
) -> Result<()> {
    if derived.source.memory_space_id != key.memory_space_id
        || derived.source.channel_id != key.channel_id
        || derived.source.conversation_id != key.conversation_id
    {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref source does not match conversation key",
        ));
    }
    if derived.source.turn_id.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref turn_id must not be empty",
        ));
    }
    if derived.store_key.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref store_key must not be empty",
        ));
    }
    Ok(())
}

pub(crate) fn validate_conversation_recall_owner_for_scope(
    namespace: &str,
    physical_key: &str,
    value: &serde_json::Value,
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> Result<()> {
    let valid = match namespace {
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
            let header = bm_core::compact_runtime::json::from_value_ref::<
                bm_core::memory::TranscriptTurnHeader,
            >(value)
            .map_err(|error| {
                Error::config(
                    "typed_recall_manifest_closure",
                    format!("conversation turn decode failed: {error}"),
                )
            })?;
            header.key.memory_space_id == memory_space_id
                && header.mounted_subject_id == mounted_subject_id
                && header.storage_key() == physical_key
        }
        "conversation_transcript_attr" => {
            let attr =
                bm_core::compact_runtime::json::from_value_ref::<TranscriptAttrEnvelope>(value)
                    .map_err(|error| {
                        Error::config(
                            "typed_recall_manifest_closure",
                            format!("conversation attr decode failed: {error}"),
                        )
                    })?;
            attr.validate()?;
            attr.target.key.memory_space_id == memory_space_id
                && transcript_attr_storage_key(&attr.target.key, mounted_subject_id, &attr)
                    == physical_key
        }
        "conversation_transcript_derived_ref" => {
            let derived = bm_core::compact_runtime::json::from_value_ref::<DerivedMemoryRef>(value)
                .map_err(|error| {
                    Error::config(
                        "typed_recall_manifest_closure",
                        format!("conversation derived-ref decode failed: {error}"),
                    )
                })?;
            let key = ConversationKey::new(
                &derived.source.memory_space_id,
                &derived.source.channel_id,
                &derived.source.conversation_id,
            )?;
            validate_derived_ref_matches_key(&key, &derived)?;
            key.memory_space_id == memory_space_id
                && exact_derived_owner_subject(&derived)? == mounted_subject_id
                && transcript_derived_ref_storage_key(&key, mounted_subject_id, &derived)?
                    == physical_key
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::config(
            "typed_recall_manifest_closure",
            "conversation recall owner key or exact subject scope is not canonical",
        ))
    }
}

pub(super) fn exact_derived_owner_subject(derived: &DerivedMemoryRef) -> Result<&str> {
    let subject_id = derived
        .subject_id
        .as_deref()
        .or(derived.source.subject_id.as_deref())
        .ok_or_else(|| {
            Error::config(
                "conversation_transcript_derived_ref",
                "derived memory ref requires an exact subject owner",
            )
        })?;
    if derived
        .subject_id
        .as_deref()
        .zip(derived.source.subject_id.as_deref())
        .is_some_and(|(owner, source_owner)| owner != source_owner)
    {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref owner and source subject differ",
        ));
    }
    Ok(subject_id)
}

pub(super) fn transcript_owner_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}__subject__{}__",
        key.storage_key(),
        stable_hash_bytes_hex(mounted_subject_id.as_bytes())
    )
}

pub(super) fn transcript_derived_ref_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}derived_ref__",
        transcript_owner_storage_key_prefix(key, mounted_subject_id)
    )
}

pub(crate) fn transcript_derived_ref_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    derived: &DerivedMemoryRef,
) -> Result<String> {
    let payload = bm_core::compact_runtime::json::to_string(derived)
        .map_err(|error| Error::config("conversation_transcript_derived_ref", error.to_string()))?;
    Ok(format!(
        "{}{}",
        transcript_derived_ref_storage_key_prefix(key, mounted_subject_id),
        stable_hash_bytes_hex(payload.as_bytes())
    ))
}

pub(super) fn transcript_attr_rejection(
    attr: &TranscriptAttrEnvelope,
    reason: impl Into<String>,
) -> TranscriptAttrWriteRejection {
    TranscriptAttrWriteRejection {
        attr_id: attr.attr_id.clone(),
        attr_key: attr.key.clone(),
        reason: reason.into(),
    }
}

pub(super) fn transcript_attr_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}attr__",
        transcript_owner_storage_key_prefix(key, mounted_subject_id)
    )
}

pub(super) fn transcript_attr_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    attr: &TranscriptAttrEnvelope,
) -> String {
    format!(
        "{}{}",
        transcript_attr_storage_key_prefix(key, mounted_subject_id),
        stable_hash_bytes_hex(attr.attr_id.as_bytes())
    )
}

pub(super) fn transcript_attr_repair_target_from_value(
    value: &serde_json::Value,
) -> (String, Option<String>) {
    let Some(target) = value.get("target") else {
        return ("*".to_string(), None);
    };
    let turn_id = target
        .get("turn_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("*")
        .to_string();
    let message_id = target
        .get("message_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);
    (turn_id, message_id)
}

impl ScopedLongTermMemoryStore {
    pub(super) fn scope_manifest(&self) -> Result<Option<LongTermMemoryVersionScopeManifest>> {
        let key =
            long_term_version_scope_manifest_key(&self.memory_space_id, &self.factual_owner_id)?;
        let manifest = self
            .platform
            .json_get::<LongTermMemoryVersionScopeManifest>(
                crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                &key,
            )?;
        if manifest
            .as_ref()
            .is_some_and(|manifest| manifest.physical_key != key)
        {
            return Err(Error::config(
                "long_term_storage_scope",
                "long-term scope manifest physical key drift",
            ));
        }
        Ok(manifest)
    }

    pub(super) fn current_projection_for_head(
        &self,
        head: &LongTermMemoryHeadManifest,
    ) -> Result<LongTermMemoryEntry> {
        let material_key = long_term_version_material_key(
            &self.memory_space_id,
            &self.factual_owner_id,
            &head.owner_ref,
            head.current_revision,
        )?;
        let material = self
            .platform
            .json_get::<LongTermMemoryVersionMaterial>(
                crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                &material_key,
            )?
            .ok_or_else(|| {
                Error::config(
                    "long_term_storage_scope",
                    "head current material is missing",
                )
            })?;
        Self::verified_projection(head, material)
    }

    pub(super) fn verified_projection(
        head: &LongTermMemoryHeadManifest,
        material: LongTermMemoryVersionMaterial,
    ) -> Result<LongTermMemoryEntry> {
        let expected_digest = head
            .retained_revision_digests
            .iter()
            .find(|entry| entry.owner_revision == head.current_revision)
            .map(|entry| entry.content_digest.as_str());
        if material.memory_space_id != head.memory_space_id
            || material.factual_owner_id != head.factual_owner_id
            || material.owner_ref != head.owner_ref
            || material.owner_revision != head.current_revision
            || expected_digest != Some(material.content_digest.as_str())
        {
            return Err(Error::config(
                "long_term_storage_scope",
                "head current material identity or digest drift",
            ));
        }
        material.to_current_projection()
    }
}

impl bm_core::memory::LongTermMemoryReadStore for ScopedLongTermMemoryStore {
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let entries = bm_core::memory::LongTermMemoryReadStore::list(self, usize::MAX)?;
        Ok(bm_core::memory::filter_and_rank_long_term_entries(
            entries,
            query,
            source_chat_id,
            current_unix_secs(),
            (limit > 0).then_some(limit),
        ))
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id.to_string());
        let key =
            long_term_version_head_key(&self.memory_space_id, &self.factual_owner_id, &owner_ref)?;
        let Some(head) = self.platform.json_get::<LongTermMemoryHeadManifest>(
            crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            &key,
        )?
        else {
            return Ok(None);
        };
        if head.owner_ref != owner_ref || !head.validate_contract().accepted {
            return Err(Error::config(
                "long_term_storage_scope",
                "long-term head identity or contract drift",
            ));
        }
        if head.terminal_transition_ref.is_some() {
            return Ok(None);
        }
        self.current_projection_for_head(&head).map(Some)
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let Some(manifest) = self.scope_manifest()? else {
            return Ok(Vec::new());
        };
        let mut entries = Vec::new();
        for binding in &manifest.head_bindings {
            let head = self
                .platform
                .json_get::<LongTermMemoryHeadManifest>(
                    crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                    &binding.head_physical_key,
                )?
                .ok_or_else(|| Error::config("long_term_storage_scope", "scope head is missing"))?;
            if LongTermMemoryVersionHeadBinding::from_head(&head)? != *binding {
                return Err(Error::config(
                    "long_term_storage_scope",
                    "scope head binding drift",
                ));
            }
            if head.terminal_transition_ref.is_some() {
                continue;
            }
            entries.push(self.current_projection_for_head(&head)?);
        }
        entries.compact_sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        if limit > 0 {
            entries.truncate(limit);
        }
        Ok(entries)
    }

    fn count(&self) -> Result<usize> {
        Ok(bm_core::memory::LongTermMemoryReadStore::list(self, usize::MAX)?.len())
    }
}

pub(super) trait ScopedControlReadDoc: Sized {
    const EXPECTED_NAMESPACE: &'static str;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: serde_json::Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self>;
}

fn ensure_scoped_control_key(
    namespace: &str,
    physical_key: &str,
    memory_space_id: &str,
    logical_key: &str,
) -> Result<()> {
    let expected = scoped_long_term_control_storage_key(memory_space_id, namespace, logical_key)?;
    if expected != physical_key {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane document physical key is not canonical",
        ));
    }
    Ok(())
}

impl ScopedControlReadDoc for LongTermMemoryControlRevision {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_CONTROL_REVISION_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: serde_json::Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        let revision = bm_core::compact_runtime::json::from_value::<Self>(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control revision decode failed: {e}"),
            )
        })?;
        if revision.memory_space_id != memory_space_id
            || revision.factual_owner_id != factual_owner_id
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control revision owner scope differs from the manifest scope",
            ));
        }
        ensure_scoped_control_key(
            namespace,
            physical_key,
            memory_space_id,
            &revision.revision_id,
        )?;
        Ok(revision)
    }
}

impl ScopedControlReadDoc for LongTermMemoryTombstone {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: serde_json::Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        let tombstone = bm_core::compact_runtime::json::from_value::<Self>(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control tombstone decode failed: {e}"),
            )
        })?;
        tombstone.validate_contract().map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control tombstone contract failed: {e}"),
            )
        })?;
        if tombstone.memory_space_id != memory_space_id
            || tombstone.factual_owner_id != factual_owner_id
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control tombstone owner scope differs from the manifest scope",
            ));
        }
        ensure_scoped_control_key(
            namespace,
            physical_key,
            memory_space_id,
            &tombstone.record_id,
        )?;
        Ok(tombstone)
    }
}

impl ScopedControlReadDoc for MemoryLongTermGovernancePolicy {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_GOVERNANCE_POLICY_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: serde_json::Value,
        memory_space_id: &str,
        _factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        crate::store_internal::schema::require_control_object_fields(
            namespace,
            &value,
            |detail| Error::config("control_plane_scope_manifest", detail),
        )?;
        let policy = bm_core::compact_runtime::json::from_value::<Self>(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("governance policy decode failed: {e}"),
            )
        })?;
        if policy.memory_space_id != memory_space_id
            || policy.selector.memory_space_id.as_deref() != Some(memory_space_id)
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "governance policy must declare the exact memory-space closure",
            ));
        }
        ensure_scoped_control_key(namespace, physical_key, memory_space_id, &policy.policy_id)?;
        Ok(policy)
    }
}

impl ScopedControlReadDoc for LongTermMemoryControlAuditEvent {
    const EXPECTED_NAMESPACE: &'static str = LONG_TERM_CONTROL_AUDIT_NAMESPACE;

    fn decode_for_scope(
        namespace: &str,
        physical_key: &str,
        value: serde_json::Value,
        memory_space_id: &str,
        factual_owner_id: &str,
    ) -> Result<Self> {
        if namespace != Self::EXPECTED_NAMESPACE {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
        crate::store_internal::schema::require_control_object_fields(
            namespace,
            &value,
            |detail| Error::config("control_plane_scope_manifest", detail),
        )?;
        let audit = bm_core::compact_runtime::json::from_value::<Self>(value).map_err(|e| {
            Error::config(
                "control_plane_scope_manifest",
                format!("control audit decode failed: {e}"),
            )
        })?;
        if audit.memory_space_id.as_deref() != Some(memory_space_id)
            || audit.factual_owner_id != factual_owner_id
            || audit.effects.iter().any(|effect| match effect {
                ControlEffectRef::Revision {
                    factual_owner_id: effect_owner_id,
                    ..
                }
                | ControlEffectRef::Tombstone {
                    factual_owner_id: effect_owner_id,
                    ..
                }
                | ControlEffectRef::Policy {
                    factual_owner_id: effect_owner_id,
                    ..
                } => effect_owner_id != factual_owner_id,
            })
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control audit owner closure differs from the manifest scope",
            ));
        }
        ensure_scoped_control_key(namespace, physical_key, memory_space_id, &audit.event_id)?;
        Ok(audit)
    }
}

impl ScopedLongTermMemoryControlReadStore {
    pub(super) fn list_scoped<T>(&self, namespace: &str) -> Result<Vec<T>>
    where
        T: ScopedControlReadDoc,
    {
        let manifest_key =
            control_plane_scope_manifest_key(&self.memory_space_id, &self.control_owner_id)?;
        let mut session = self
            .platform
            .engine
            .open_immutable_read_session(self.platform.capacity)?;
        let manifest_reads = session.read_json_known_keys(&[(
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            manifest_key.clone(),
        )])?;
        let manifest_value = manifest_reads
            .into_iter()
            .next()
            .and_then(|read| read.value);
        let Some(manifest_value) = manifest_value else {
            return Ok(Vec::new());
        };
        let manifest =
            bm_core::compact_runtime::json::from_value::<ControlPlaneScopeManifest>(manifest_value)
                .map_err(|error| {
                    Error::config(
                        "control_plane_scope_manifest",
                        format!("control read manifest decode failed: {error}"),
                    )
                })?;
        manifest.validate(self.platform.capacity.kv_max_entries)?;
        if manifest.physical_key != manifest_key
            || manifest.memory_space_id != self.memory_space_id
            || manifest.mounted_subject_id != self.control_owner_id
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control read manifest differs from the exact mounted subject scope",
            ));
        }
        let entries = manifest
            .entries
            .iter()
            .filter(|entry| entry.namespace == namespace)
            .collect::<Vec<_>>();
        let addresses = entries
            .iter()
            .map(|entry| (entry.namespace.clone(), entry.key.clone()))
            .collect::<Vec<_>>();
        let reads = session.read_json_known_keys(&addresses)?;
        if reads.len() != entries.len() {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "bounded control read returned the wrong address count",
            ));
        }
        reads
            .into_iter()
            .zip(entries)
            .map(|(read, entry)| {
                if read.namespace != entry.namespace || read.key != entry.key {
                    return Err(Error::config(
                        "control_plane_scope_manifest",
                        "bounded control read returned a wrong address",
                    ));
                }
                let value = read.value.ok_or_else(|| {
                    Error::config(
                        "control_plane_scope_manifest",
                        "manifested control document is missing",
                    )
                })?;
                entry.validate_value(&value)?;
                T::decode_for_scope(
                    namespace,
                    &entry.key,
                    value,
                    &self.memory_space_id,
                    &self.control_owner_id,
                )
            })
            .collect()
    }
}

impl LongTermMemoryControlReadStore for ScopedLongTermMemoryControlReadStore {
    fn list_long_term_control_revisions(
        &self,
        record_id: &str,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlRevision>> {
        let mut revisions = self
            .list_scoped::<LongTermMemoryControlRevision>(LONG_TERM_CONTROL_REVISION_NAMESPACE)?;
        revisions
            .retain(|revision| revision.transition.predecessor.owner_ref.owner_id == record_id);
        revisions.compact_sort_by_key(|revision| std::cmp::Reverse(revision.created_at));
        revisions.truncate(limit);
        Ok(revisions)
    }

    fn get_long_term_control_tombstone(
        &self,
        record_id: &str,
    ) -> Result<Option<LongTermMemoryTombstone>> {
        Ok(self
            .list_scoped::<LongTermMemoryTombstone>(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?
            .into_iter()
            .find(|tombstone| tombstone.record_id == record_id))
    }

    fn list_long_term_control_tombstones(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryTombstone>> {
        let mut tombstones =
            self.list_scoped::<LongTermMemoryTombstone>(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?;
        tombstones.compact_sort_by_key(|tombstone| std::cmp::Reverse(tombstone.created_at));
        tombstones.truncate(limit);
        Ok(tombstones)
    }

    fn list_long_term_governance_policies(
        &self,
        limit: usize,
    ) -> Result<Vec<MemoryLongTermGovernancePolicy>> {
        let mut policies = self
            .list_scoped::<MemoryLongTermGovernancePolicy>(LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)?;
        policies.compact_sort_by_key(|policy| std::cmp::Reverse(policy.updated_at));
        policies.truncate(limit);
        Ok(policies)
    }

    fn list_long_term_control_audit(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlAuditEvent>> {
        let mut events =
            self.list_scoped::<LongTermMemoryControlAuditEvent>(LONG_TERM_CONTROL_AUDIT_NAMESPACE)?;
        events.compact_sort_by_key(|event| std::cmp::Reverse(event.created_at));
        events.truncate(limit);
        Ok(events)
    }
}

impl TurnContinuityEvidenceStore for StorePlatform {
    fn append(&self, _chat_id: &str, _evidence: &TurnContinuityEvidence) -> Result<()> {
        Err(Error::config(
            "turn_continuity_evidence",
            "legacy turn_continuity_evidence namespace retired; use soul_turn_persona_evidence",
        ))
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Err(Error::config(
            "turn_continuity_evidence",
            "legacy turn_continuity_evidence namespace retired; use soul_turn_persona_evidence",
        ))
    }

    fn list_recent(&self, _chat_id: &str, _limit: usize) -> Result<Vec<TurnContinuityEvidence>> {
        Ok(Vec::new())
    }
}

// A raw Platform has no verified generation, manifest or disclosure view.
// PrivateGardenStore access is only meaningful on the verified Soul view
// and its governed planning overlay.
fn missing_garden_authority<T>() -> Result<T> {
    Err(Error::config_code(
        "private_garden",
        "verified_soul_view_required",
    ))
}

impl PrivateGardenStore for StorePlatform {
    fn list(&self, _subject: &str, _limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        missing_garden_authority()
    }
    fn read(&self, _subject: &str, _path: &str) -> Result<Option<PrivateGardenDoc>> {
        missing_garden_authority()
    }
    fn write(
        &self,
        _subject: &str,
        _path: &str,
        _content: &str,
        _now: u64,
    ) -> Result<PrivateGardenDocRecord> {
        missing_garden_authority()
    }
    fn move_doc(
        &self,
        _subject: &str,
        _from: &str,
        _to: &str,
        _now: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        missing_garden_authority()
    }
    fn delete(&self, _subject: &str, _path: &str) -> Result<bool> {
        missing_garden_authority()
    }
}

impl RemindAtStore for StorePlatform {
    fn get(
        &self,
        channel: &str,
        chat_id: &str,
        id: &str,
    ) -> Result<Option<bm_core::reminder::ReminderItem>> {
        self.json_get("remind_at", &triple_key(channel, chat_id, id))
    }

    fn upsert(&self, reminder: &bm_core::reminder::ReminderItem) -> Result<()> {
        self.json_put(
            "remind_at",
            &triple_key(&reminder.channel, &reminder.chat_id, &reminder.id),
            reminder,
        )
    }

    fn delete(&self, channel: &str, chat_id: &str, id: &str) -> Result<bool> {
        self.json_delete("remind_at", &triple_key(channel, chat_id, id))
    }

    fn list_due(
        &self,
        now_unix_secs: u64,
        limit: usize,
    ) -> Result<Vec<bm_core::reminder::ReminderItem>> {
        let mut items =
            self.json_list::<bm_core::reminder::ReminderItem>("remind_at", usize::MAX)?;
        items.retain(|item| item.at_unix_secs > 0 && item.at_unix_secs <= now_unix_secs);
        items.compact_sort_by_key(|item| item.at_unix_secs);
        items.truncate(limit);
        Ok(items)
    }

    fn delete_due(&self, reminder: &bm_core::reminder::ReminderItem) -> Result<bool> {
        self.json_delete(
            "remind_at",
            &triple_key(&reminder.channel, &reminder.chat_id, &reminder.id),
        )
    }

    fn next_due_at(&self) -> Result<Option<u64>> {
        let mut due_times = self
            .json_list::<bm_core::reminder::ReminderItem>("remind_at", usize::MAX)?
            .into_iter()
            .filter_map(|item| (item.at_unix_secs > 0).then_some(item.at_unix_secs))
            .collect::<Vec<_>>();
        due_times.compact_sort();
        Ok(due_times.into_iter().next())
    }

    fn list_upcoming(
        &self,
        channel: &str,
        chat_id: &str,
        now_unix_secs: u64,
        limit: usize,
    ) -> Result<Vec<bm_core::reminder::ReminderItem>> {
        let mut items =
            self.json_list::<bm_core::reminder::ReminderItem>("remind_at", usize::MAX)?;
        items.retain(|item| {
            item.channel == channel && item.chat_id == chat_id && item.at_unix_secs > now_unix_secs
        });
        items.compact_sort_by_key(|item| item.at_unix_secs);
        items.truncate(limit);
        Ok(items)
    }
}

impl TaskStore for StorePlatform {
    fn list(&self, _channel: &str, _chat_id: &str, _query: TaskQuery) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<Option<TaskItem>> {
        Ok(None)
    }

    fn upsert(&self, _task: &TaskItem) -> Result<()> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn list_due_unnotified(&self, _now_unix_secs: u64, _limit: usize) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn mark_due_notified(&self, _task: &TaskItem, _notified_at_unix_secs: u64) -> Result<bool> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn next_due_at(&self) -> Result<Option<u64>> {
        Ok(None)
    }
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(super) fn canonical_transaction_timestamp(
    batch: &StoreMutationBatch,
    runtime_timestamp_unix_secs: Option<u64>,
) -> Result<u64> {
    let event_timestamp = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::AppendEvent { event } => Some(event.timestamp_unix_secs),
            _ => None,
        })
        .try_fold(None, |observed, timestamp| match observed {
            Some(existing) if existing != timestamp => Err(Error::config(
                "memory_write_transaction_timestamp",
                "transaction events do not share one canonical runtime timestamp",
            )),
            Some(existing) => Ok(Some(existing)),
            None => Ok(Some(timestamp)),
        })?;
    match (runtime_timestamp_unix_secs, event_timestamp) {
        (Some(runtime), Some(event)) if runtime != event => Err(Error::config(
            "memory_write_transaction_timestamp",
            "explicit runtime clock does not match the transaction event timestamp",
        )),
        (Some(runtime), _) => Ok(runtime),
        (None, Some(event)) => Ok(event),
        (None, None) => Ok(current_unix_secs()),
    }
}

pub(super) fn current_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[cfg(not(target_os = "espidf"))]
pub(super) fn in_memory_engine(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    now_secs: u64,
) -> Result<(Arc<dyn StoreEngine>, StoreRepairReport, StoreSchemaManifest)> {
    Ok((
        Arc::new(crate::InMemoryStoreEngine::new_with_admission_authority(
            capacity,
            admission_authority,
        )),
        StoreRepairReport::clean(),
        StoreSchemaManifest::new(config.backend, config.profile, now_secs),
    ))
}

#[cfg(target_os = "espidf")]
pub(super) fn in_memory_engine(
    _config: &StoreBackendConfig,
    _capacity: StoreCapacityBudget,
    _admission_authority: StoreAdmissionAuthority,
    _now_secs: u64,
) -> Result<(Arc<dyn StoreEngine>, StoreRepairReport, StoreSchemaManifest)> {
    Err(Error::config_code(
        "store_platform_open",
        "in_memory_backend_disabled_on_espidf",
    ))
}

#[cfg(feature = "sqlite-store")]
pub(super) fn sqlite_engine(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    open_preflight: &StoreOpenPreflight,
) -> Result<(
    Arc<dyn StoreEngine>,
    StoreSchemaManifest,
    super::super::error::SqliteOpenObservation,
    StoreOpenClosureCertificate,
)> {
    let (engine, manifest) = SqliteStoreEngine::open_with_capacity_and_authority(
        config,
        capacity,
        admission_authority,
        open_preflight,
    )?;
    let observation = engine.open_observation;
    let certificate = engine.soul_certificate.clone();
    Ok((Arc::new(engine), manifest, observation, certificate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v10_scoped_control_read_doc_rejects_unknown_and_missing_fields() {
        let mut policy = serde_json::json!({
            "schema_version": LONG_TERM_CONTROL_SCHEMA_VERSION,
            "policy_revision": 1,
            "memory_space_id": "space-a",
            "policy_id": "pol-1",
            "kind": "suppress_topic",
            "selector": {
                "memory_space_id": "space-a"
            },
            "reason": "test",
            "created_at": 100,
            "updated_at": 100
        });
        let policy_key = scoped_long_term_control_storage_key(
            "space-a",
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            "pol-1",
        )
        .expect("policy key");

        // Baseline valid policy must decode cleanly (prevents false-green guard).
        let decoded_policy = MemoryLongTermGovernancePolicy::decode_for_scope(
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            &policy_key,
            policy.clone(),
            "space-a",
            "space-a",
        )
        .expect("baseline valid policy must decode");
        assert_eq!(decoded_policy.policy_id, "pol-1");

        // Unknown field must be rejected by require_control_object_fields before typed decode.
        let mut policy_unknown = policy.clone();
        policy_unknown
            .as_object_mut()
            .expect("object")
            .insert("unexpected_extra".to_string(), serde_json::json!(true));
        let err = MemoryLongTermGovernancePolicy::decode_for_scope(
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            &policy_key,
            policy_unknown,
            "space-a",
            "space-a",
        )
        .expect_err("unknown policy field must fail");
        assert_eq!(err.stage(), "control_plane_scope_manifest");
        assert!(
            err.to_string().contains("exact schema"),
            "expected exact-schema rejection, got: {err}"
        );

        // Missing required field must be rejected by require_control_object_fields.
        policy.as_object_mut().expect("object").remove("reason");
        let err = MemoryLongTermGovernancePolicy::decode_for_scope(
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            &policy_key,
            policy,
            "space-a",
            "space-a",
        )
        .expect_err("missing required policy field must fail");
        assert_eq!(err.stage(), "control_plane_scope_manifest");
        assert!(
            err.to_string().contains("exact schema"),
            "expected exact-schema rejection, got: {err}"
        );

        let mut audit = serde_json::json!({
            "schema_version": LONG_TERM_CONTROL_SCHEMA_VERSION,
            "event_id": "evt-1",
            "transaction_id": "tx-1",
            "operation": "policy_suppress",
            "effects": [],
            "reason": "test",
            "factual_owner_id": "space-a",
            "memory_space_id": "space-a",
            "created_at": 100
        });
        let audit_key = scoped_long_term_control_storage_key(
            "space-a",
            LONG_TERM_CONTROL_AUDIT_NAMESPACE,
            "evt-1",
        )
        .expect("audit key");

        // Baseline valid audit must decode cleanly (prevents false-green guard).
        let decoded_audit = LongTermMemoryControlAuditEvent::decode_for_scope(
            LONG_TERM_CONTROL_AUDIT_NAMESPACE,
            &audit_key,
            audit.clone(),
            "space-a",
            "space-a",
        )
        .expect("baseline valid audit must decode");
        assert_eq!(decoded_audit.event_id, "evt-1");

        // Unknown field on audit must be rejected by require_control_object_fields.
        let mut audit_unknown = audit.clone();
        audit_unknown
            .as_object_mut()
            .expect("object")
            .insert("rogue_field".to_string(), serde_json::json!(123));
        let err = LongTermMemoryControlAuditEvent::decode_for_scope(
            LONG_TERM_CONTROL_AUDIT_NAMESPACE,
            &audit_key,
            audit_unknown,
            "space-a",
            "space-a",
        )
        .expect_err("unknown audit field must fail");
        assert_eq!(err.stage(), "control_plane_scope_manifest");
        assert!(
            err.to_string().contains("exact schema"),
            "expected exact-schema rejection, got: {err}"
        );

        // Missing required field on audit must be rejected by require_control_object_fields.
        audit
            .as_object_mut()
            .expect("object")
            .remove("transaction_id");
        let err = LongTermMemoryControlAuditEvent::decode_for_scope(
            LONG_TERM_CONTROL_AUDIT_NAMESPACE,
            &audit_key,
            audit,
            "space-a",
            "space-a",
        )
        .expect_err("missing required audit field must fail");
        assert_eq!(err.stage(), "control_plane_scope_manifest");
        assert!(
            err.to_string().contains("exact schema"),
            "expected exact-schema rejection, got: {err}"
        );
    }
}
