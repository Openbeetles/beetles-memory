#![allow(dead_code, unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::*;

pub(super) const TRANSCRIPT_OPEN_CLOSURE_NAMESPACES: &[&str] = &[
    "conversation_transcript",
    CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    TRANSCRIPT_CATALOG_ROOT_NAMESPACE,
    TRANSCRIPT_CATALOG_PAGE_NAMESPACE,
    TRANSCRIPT_TIME_ROOT_NAMESPACE,
    TRANSCRIPT_TIME_POSTING_NAMESPACE,
    TRANSCRIPT_SEARCH_ROOT_NAMESPACE,
    TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
    TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
];

impl StorePlatform {
    pub(crate) fn read_governed_evidence_exact(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        request: StoreGovernedEvidenceExactReadRequest,
    ) -> Result<StoreGovernedEvidenceExactReadResult> {
        let stage = "governed_evidence_exact_read_admission";
        runtime_budget.validate_for_admission(current_unix_secs())?;
        let active_report = crate::RuntimeBudgetLease::active_report(
            &self.runtime_budget_authority,
        )
        .ok_or_else(|| {
            Error::config(
                stage,
                "exact evidence read requires an active request-scoped runtime budget lease",
            )
        })?;
        if active_report.report_id != runtime_budget.report_id {
            return Err(Error::config(
                stage,
                "exact evidence read budget identity differs from the active request lease",
            ));
        }
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let mut session = self.engine.open_immutable_read_session(capacity)?;
        read_governed_evidence_exact_in_session(session.as_mut(), &request)
    }

    fn plan_search_posting_upsert(
        &self,
        record: &TranscriptTurnRecord,
        digest: &str,
        additions: Vec<TranscriptPostingLocatorV1>,
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        let root_key = search_root_key(&record.key.memory_space_id, &record.subject, digest);
        let root_before = self
            .engine
            .get_json_value(TRANSCRIPT_SEARCH_ROOT_NAMESPACE, &root_key)?;
        let previous_root = root_before
            .clone()
            .map(bm_core::compact_runtime::json::from_value::<TranscriptSearchPostingRootV1>)
            .transpose()
            .map_err(|error| {
                Error::config("conversation_transcript_search_index", error.to_string())
            })?;
        if let Some(root) = previous_root.as_ref() {
            root.validate()?;
            let last_page_id = root.page_count.saturating_sub(1);
            let last_key = search_posting_key(
                &record.key.memory_space_id,
                &record.subject,
                digest,
                last_page_id,
            );
            let last_before = self
                .engine
                .get_json_value(TRANSCRIPT_SEARCH_POSTING_NAMESPACE, &last_key)?
                .ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_search_index",
                        "search root references a missing tail page",
                    )
                })?;
            let last_page = bm_core::compact_runtime::json::from_value::<
                TranscriptSearchPostingPageV1,
            >(last_before.clone())
            .map_err(|error| {
                Error::config("conversation_transcript_search_index", error.to_string())
            })?;
            last_page.validate_for_root(root)?;
            let order = |entry: &TranscriptPostingLocatorV1| {
                (
                    entry.locator.observed_at,
                    entry.locator.turn_sequence,
                    entry.message_sequence,
                    entry.locator.message_id.clone(),
                )
            };
            let mut additions = additions.clone();
            additions.compact_sort_by_key(&order);
            if last_page.locators.last().is_some_and(|last| {
                additions
                    .first()
                    .is_some_and(|first| order(first) > order(last))
            }) {
                let revision = root.revision.saturating_add(1);
                let mut tail = last_page.locators.clone();
                tail.extend(additions);
                let added_pages = tail.len().div_ceil(TRANSCRIPT_QUERY_PAGE_CAPACITY);
                let page_count =
                    last_page_id.saturating_add(u64::try_from(added_pages).unwrap_or(u64::MAX));
                let next_root = TranscriptSearchPostingRootV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    memory_space_id: record.key.memory_space_id.clone(),
                    mounted_subject_id: record.subject.clone(),
                    term_digest: digest.to_string(),
                    revision,
                    page_count,
                    entry_count: root.entry_count.saturating_add(
                        u64::try_from(tail.len() - last_page.locators.len()).unwrap_or(u64::MAX),
                    ),
                };
                let mut plans = vec![(
                    TRANSCRIPT_SEARCH_ROOT_NAMESPACE,
                    root_key,
                    bm_core::compact_runtime::json::to_value(next_root).map_err(|error| {
                        Error::config("conversation_transcript_search_index", error.to_string())
                    })?,
                    root_before,
                )];
                for (offset, chunk) in tail.chunks(TRANSCRIPT_QUERY_PAGE_CAPACITY).enumerate() {
                    let page_id =
                        last_page_id.saturating_add(u64::try_from(offset).unwrap_or(u64::MAX));
                    let key = search_posting_key(
                        &record.key.memory_space_id,
                        &record.subject,
                        digest,
                        page_id,
                    );
                    plans.push((
                        TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
                        key,
                        bm_core::compact_runtime::json::to_value(TranscriptSearchPostingPageV1 {
                            schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                            memory_space_id: record.key.memory_space_id.clone(),
                            mounted_subject_id: record.subject.clone(),
                            term_digest: digest.to_string(),
                            page_id,
                            revision: if page_id == last_page_id {
                                last_page.revision.saturating_add(1)
                            } else {
                                1
                            },
                            locators: chunk.to_vec(),
                        })
                        .map_err(|error| {
                            Error::config("conversation_transcript_search_index", error.to_string())
                        })?,
                        (page_id == last_page_id).then(|| last_before.clone()),
                    ));
                }
                return Ok(plans);
            }
        }
        let mut previous_pages = Vec::new();
        let mut locators = Vec::new();
        for page_id in 0..previous_root
            .as_ref()
            .map(|root| root.page_count)
            .unwrap_or(0)
        {
            let key = search_posting_key(
                &record.key.memory_space_id,
                &record.subject,
                digest,
                page_id,
            );
            let value = self
                .engine
                .get_json_value(TRANSCRIPT_SEARCH_POSTING_NAMESPACE, &key)?
                .ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_search_index",
                        "search root references a missing page",
                    )
                })?;
            let page = bm_core::compact_runtime::json::from_value::<TranscriptSearchPostingPageV1>(
                value.clone(),
            )
            .map_err(|error| {
                Error::config("conversation_transcript_search_index", error.to_string())
            })?;
            locators.extend(page.locators);
            previous_pages.push((key, value));
        }
        for addition in additions {
            locators.retain(|candidate| candidate.locator != addition.locator);
            locators.push(addition);
        }
        locators.compact_sort_by_key(|candidate| {
            (
                candidate.locator.observed_at,
                candidate.locator.turn_sequence,
                candidate.message_sequence,
                candidate.locator.message_id.clone(),
            )
        });
        let revision = previous_root
            .as_ref()
            .map(|root| root.revision.saturating_add(1))
            .unwrap_or(1);
        let page_count = u64::try_from(locators.len().div_ceil(TRANSCRIPT_QUERY_PAGE_CAPACITY))
            .unwrap_or(u64::MAX);
        let mut plans = vec![(
            TRANSCRIPT_SEARCH_ROOT_NAMESPACE,
            root_key,
            bm_core::compact_runtime::json::to_value(TranscriptSearchPostingRootV1 {
                schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                memory_space_id: record.key.memory_space_id.clone(),
                mounted_subject_id: record.subject.clone(),
                term_digest: digest.to_string(),
                revision,
                page_count,
                entry_count: u64::try_from(locators.len()).unwrap_or(u64::MAX),
            })
            .map_err(|error| {
                Error::config("conversation_transcript_search_index", error.to_string())
            })?,
            root_before,
        )];
        for (page_id, chunk) in locators.chunks(TRANSCRIPT_QUERY_PAGE_CAPACITY).enumerate() {
            let page_id = u64::try_from(page_id).unwrap_or(u64::MAX);
            let key = search_posting_key(
                &record.key.memory_space_id,
                &record.subject,
                digest,
                page_id,
            );
            plans.push((
                TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
                key.clone(),
                bm_core::compact_runtime::json::to_value(TranscriptSearchPostingPageV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    memory_space_id: record.key.memory_space_id.clone(),
                    mounted_subject_id: record.subject.clone(),
                    term_digest: digest.to_string(),
                    page_id,
                    revision,
                    locators: chunk.to_vec(),
                })
                .map_err(|error| {
                    Error::config("conversation_transcript_search_index", error.to_string())
                })?,
                previous_pages
                    .iter()
                    .find(|(candidate, _)| candidate == &key)
                    .map(|(_, value)| value.clone()),
            ));
        }
        Ok(plans)
    }

    pub(super) fn append_transcript_search_index_plans(
        &self,
        record: &TranscriptTurnRecord,
        plans: &mut Vec<RecallIndexMutationPlan>,
    ) -> Result<()> {
        let mut by_term = BTreeMap::<String, Vec<TranscriptPostingLocatorV1>>::new();
        let mut manifests = Vec::<(TranscriptLocator, Vec<String>)>::new();
        for (locator, content, message_sequence) in message_locators(record) {
            let posting_locator = TranscriptPostingLocatorV1 {
                locator: locator.clone(),
                message_sequence,
                lifecycle_state: record.lifecycle_state,
                redaction_state: record.redaction_state,
            };
            let mut term_digests = TranscriptSearchNormalizerV1::index_terms(
                content,
                MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE,
            )?
            .iter()
            .map(|term| term_digest(term))
            .collect::<Vec<_>>();
            term_digests.compact_sort();
            term_digests.dedup();
            for digest in &term_digests {
                by_term
                    .entry(digest.clone())
                    .or_default()
                    .push(posting_locator.clone());
            }
            manifests.push((locator, term_digests));
        }
        for (digest, additions) in by_term {
            plans.extend(self.plan_search_posting_upsert(record, &digest, additions)?);
        }
        for (locator, term_digests) in manifests {
            let manifest_key = search_message_manifest_key(&locator);
            let manifest_before = self
                .engine
                .get_json_value(TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE, &manifest_key)?;
            plans.push((
                TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE,
                manifest_key,
                bm_core::compact_runtime::json::to_value(TranscriptMessageSearchManifestV1 {
                    locator,
                    term_set_digest: term_set_digest(&term_digests),
                })
                .map_err(|error| {
                    Error::config("conversation_transcript_search_manifest", error.to_string())
                })?,
                manifest_before,
            ));
        }
        Ok(())
    }

    pub(super) fn append_transcript_lifecycle_search_index_plans(
        &self,
        changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        plans: &mut Vec<RecallIndexMutationPlan>,
    ) -> Result<()> {
        let mut by_term = BTreeMap::<String, Vec<TranscriptPostingLocatorV1>>::new();
        let mut owner = None::<TranscriptTurnRecord>;
        for (before_record, after_record) in changed {
            owner.get_or_insert_with(|| after_record.clone());
            for (locator, content, message_sequence) in message_locators(before_record) {
                let replacement = TranscriptPostingLocatorV1 {
                    locator: locator.clone(),
                    message_sequence,
                    lifecycle_state: after_record.lifecycle_state,
                    redaction_state: after_record.redaction_state,
                };
                let manifest_key = search_message_manifest_key(&locator);
                let manifest_value = self
                    .engine
                    .get_json_value(TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE, &manifest_key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_search_manifest",
                            "lifecycle target search manifest is missing",
                        )
                    })?;
                let manifest = bm_core::compact_runtime::json::from_value::<
                    TranscriptMessageSearchManifestV1,
                >(manifest_value)
                .map_err(|error| {
                    Error::config("conversation_transcript_search_manifest", error.to_string())
                })?;
                let mut term_digests = TranscriptSearchNormalizerV1::index_terms(
                    content,
                    MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE,
                )?
                .iter()
                .map(|term| term_digest(term))
                .collect::<Vec<_>>();
                term_digests.compact_sort();
                term_digests.dedup();
                if manifest.locator != locator
                    || manifest.term_set_digest != term_set_digest(&term_digests)
                {
                    return Err(Error::config(
                        "conversation_transcript_search_manifest",
                        "lifecycle target search manifest differs from canonical content",
                    ));
                }
                for digest in term_digests {
                    by_term.entry(digest).or_default().push(replacement.clone());
                }
            }
        }
        if let Some(owner) = owner.as_ref() {
            for (digest, additions) in by_term {
                plans.extend(self.plan_search_posting_upsert(owner, &digest, additions)?);
            }
        }
        Ok(())
    }

    pub(super) fn search_transcript_impl(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        query.validate()?;
        let memory_space_id = match &query.scope {
            TranscriptSearchScope::ExactConversation { key } => key.memory_space_id.as_str(),
            TranscriptSearchScope::MountedSubject {
                memory_space_id, ..
            } => memory_space_id,
        };
        let include_archived = query.lifecycle == TranscriptSearchLifecycle::ActiveAndArchived;
        let query_channel = match &query.scope {
            TranscriptSearchScope::ExactConversation { key } => Some(key.channel_id.as_str()),
            TranscriptSearchScope::MountedSubject { channel_id, .. } => channel_id.as_deref(),
        };
        let keyring =
            self.ensure_query_keyring(memory_space_id, mounted_subject_id, query_channel)?;
        let query_identity = bm_core::compact_runtime::json::to_vec(&serde_json::json!({
            "scope": &query.scope,
            "query": &query.query,
            "governance_context_digest": &query.governance_context_digest,
            "sort": query.sort,
            "lifecycle": query.lifecycle,
            "limit": query.limit,
            "view": "candidate",
        }))
        .map_err(|error| {
            Error::config("conversation_transcript_query_cursor", error.to_string())
        })?;
        let query_digest = format!("sha256:{:x}", Sha256::digest(query_identity));
        let mut snapshot_hasher = Sha256::new();
        let mut snapshot_revision = 0u64;
        let mut snapshot_entries = 0u64;
        let mut scores = BTreeMap::<
            (String, String, String, String, String),
            (u32, TranscriptPostingLocatorV1),
        >::new();
        for term in &query.query.terms {
            let digest = term_digest(term);
            let root_key = search_root_key(memory_space_id, mounted_subject_id, &digest);
            let Some(root_value) = self
                .engine
                .get_json_value(TRANSCRIPT_SEARCH_ROOT_NAMESPACE, &root_key)?
            else {
                continue;
            };
            let root = bm_core::compact_runtime::json::from_value::<TranscriptSearchPostingRootV1>(
                root_value,
            )
            .map_err(|error| {
                Error::config("conversation_transcript_search_index", error.to_string())
            })?;
            snapshot_hasher.update(bm_core::compact_runtime::json::to_vec(&root).map_err(
                |error| Error::config("conversation_transcript_search_index", error.to_string()),
            )?);
            snapshot_revision = snapshot_revision.max(root.revision);
            snapshot_entries = snapshot_entries.saturating_add(root.entry_count);
            let mut postings = Vec::new();
            for page_id in 0..root.page_count {
                let key = search_posting_key(memory_space_id, mounted_subject_id, &digest, page_id);
                let value = self
                    .engine
                    .get_json_value(TRANSCRIPT_SEARCH_POSTING_NAMESPACE, &key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_search_index",
                            "search root references a missing page",
                        )
                    })?;
                let page = bm_core::compact_runtime::json::from_value::<
                    TranscriptSearchPostingPageV1,
                >(value)
                .map_err(|error| {
                    Error::config("conversation_transcript_search_index", error.to_string())
                })?;
                postings.extend(page.locators);
            }
            for locator in postings
                .into_iter()
                .filter(|locator| locator.visible(include_archived))
            {
                let in_scope = match &query.scope {
                    TranscriptSearchScope::ExactConversation { key } => locator.locator.key == *key,
                    TranscriptSearchScope::MountedSubject { channel_id, .. } => channel_id
                        .as_ref()
                        .is_none_or(|channel| locator.locator.key.channel_id == *channel),
                };
                if !in_scope {
                    continue;
                }
                let identity = (
                    locator.locator.key.memory_space_id.clone(),
                    locator.locator.key.channel_id.clone(),
                    locator.locator.key.conversation_id.clone(),
                    locator.locator.turn_id.clone(),
                    locator.locator.message_id.clone().unwrap_or_default(),
                );
                let entry = scores.entry(identity).or_insert((0, locator));
                entry.0 = entry.0.saturating_add(1);
            }
        }
        let mut candidates = scores
            .into_values()
            .map(|(score, locator)| {
                let observed_at = locator.locator.observed_at;
                let record = self
                    .get_turn(
                        &locator.locator.key,
                        mounted_subject_id,
                        &locator.locator.turn_id,
                    )?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_search_index",
                            "posting references a missing turn",
                        )
                    })?;
                let owner_head = self
                    .load_conversation_recall_manifest(&locator.locator.key, mounted_subject_id)?
                    .1
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_search_index",
                            "posting owner head is missing",
                        )
                    })?;
                Ok((
                    TranscriptSearchCandidate {
                        record,
                        message_id: locator.locator.message_id.unwrap_or_default(),
                        score,
                        head_revision: owner_head.revision,
                        head_digest: owner_head.head_digest,
                    },
                    observed_at,
                    locator.message_sequence,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        candidates.compact_sort_by(
            |(left, left_observed_at, left_sequence),
             (right, right_observed_at, right_sequence)| {
                match query.sort {
                    TranscriptSearchSort::RelevanceThenObservedAt => right
                        .score
                        .cmp(&left.score)
                        .then_with(|| right_observed_at.cmp(left_observed_at)),
                    TranscriptSearchSort::ObservedAtDescending => {
                        right_observed_at.cmp(left_observed_at)
                    }
                }
                .then_with(|| right.record.sequence.cmp(&left.record.sequence))
                .then_with(|| right_sequence.cmp(left_sequence))
                .then_with(|| right.message_id.cmp(&left.message_id))
            },
        );
        let snapshot_digest = format!("sha256:{:x}", snapshot_hasher.finalize());
        let start = if let Some(cursor) = query.cursor.as_ref() {
            let claims = decode_cursor(&keyring, cursor)?;
            if claims.kind != "search"
                || claims.direction != "forward"
                || claims.query_digest != query_digest
                || claims.lifecycle != format!("{:?}", query.lifecycle)
                || claims.view_context != "candidate"
                || claims.limit != query.limit
                || claims.memory_space_id != memory_space_id
                || claims.mounted_subject_id != mounted_subject_id
                || claims.head_revision != snapshot_revision
                || claims.head_digest != snapshot_digest
                || claims.snapshot_upper_bound != snapshot_entries
                || claims.incarnation != keyring.incarnation
                || claims.expires_at < current_unix_secs()
            {
                return Err(Error::config(
                    "conversation_transcript_query_cursor_stale",
                    "search cursor is stale or outside query scope",
                ));
            }
            usize::try_from(claims.position).unwrap_or(usize::MAX)
        } else {
            0
        };
        if start > candidates.len() {
            return Err(Error::config(
                "conversation_transcript_query_cursor_stale",
                "search cursor position is outside snapshot",
            ));
        }
        candidates = candidates.into_iter().skip(start).collect();
        let has_more = candidates.len() > query.limit;
        candidates.truncate(query.limit);
        let now = current_unix_secs();
        let next_position = start.saturating_add(candidates.len());
        let next_cursor = if has_more {
            Some(encode_cursor(
                &keyring,
                &TranscriptQueryCursorClaimsV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    key_id: keyring.current.key_id.clone(),
                    kind: "search".to_string(),
                    direction: "forward".to_string(),
                    query_digest,
                    lifecycle: format!("{:?}", query.lifecycle),
                    view_context: "candidate".to_string(),
                    limit: query.limit,
                    memory_space_id: memory_space_id.to_string(),
                    mounted_subject_id: mounted_subject_id.to_string(),
                    channel_id: "*".to_string(),
                    conversation_id: "*".to_string(),
                    head_revision: snapshot_revision,
                    head_digest: snapshot_digest,
                    snapshot_upper_bound: snapshot_entries,
                    content_generation: snapshot_revision,
                    index_generation: snapshot_revision,
                    position: u64::try_from(next_position).unwrap_or(u64::MAX),
                    incarnation: keyring.incarnation.clone(),
                    issued_at: now,
                    expires_at: now.saturating_add(604_800).min(keyring.current.expires_at),
                },
            )?)
        } else {
            None
        };
        Ok(TranscriptSearchCandidatePage {
            candidates: candidates
                .into_iter()
                .map(|(candidate, _, _)| candidate)
                .collect(),
            next_cursor,
            has_more,
            budget_applied: false,
        })
    }
}

pub(super) fn validate_evidence_source_ref_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    max_scope_entries: usize,
) -> Result<()> {
    let stage = "memory_write_transaction_evidence_source_ref_post_image_invalid";
    let mut owner_keys = BTreeSet::new();
    let mut source_ref_keys = BTreeSet::new();
    let mut manifest_touched = false;
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
            {
                owner_keys.insert(key.clone());
            }
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE =>
            {
                source_ref_keys.insert(key.clone());
            }
            StoreMutation::PutJson { namespace, .. }
            | StoreMutation::DeleteJson { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE =>
            {
                manifest_touched = true;
            }
            _ => {}
        }
    }
    if owner_keys.is_empty() && source_ref_keys.is_empty() && !manifest_touched {
        return Ok(());
    }

    for source_ref_key in &source_ref_keys {
        let source_ref_address = (
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
            source_ref_key.clone(),
        );
        for image in [before, after] {
            let Some(source_ref) = decode_optional_governed_doc::<GovernedEvidenceSourceRef>(
                image.json.get(&source_ref_address),
                stage,
            )?
            else {
                continue;
            };
            owner_keys.insert(validate_evidence_source_ref_image(
                &source_ref,
                source_ref_key,
                batch,
                image,
                stage,
            )?);
        }
    }

    for owner_key in owner_keys {
        let owner_address = (GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(), owner_key);
        let before_owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
            before.json.get(&owner_address),
            stage,
        )?;
        let after_owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
            after.json.get(&owner_address),
            stage,
        )?;

        if let Some(before_owner) = before_owner.as_ref() {
            validate_evidence_owner_source_ref_image(
                before_owner,
                &owner_address.1,
                batch,
                before,
                stage,
            )?;
        }
        if let Some(after_owner) = after_owner.as_ref() {
            validate_evidence_owner_source_ref_image(
                after_owner,
                &owner_address.1,
                batch,
                after,
                stage,
            )?;
        }
    }
    validate_evidence_source_claim_manifest_image(before, batch, false, max_scope_entries, stage)?;
    validate_evidence_source_claim_manifest_image(after, batch, true, max_scope_entries, stage)?;
    Ok(())
}

fn validate_evidence_source_claim_manifest_image(
    image: &BackendTransactionState,
    batch: &StoreMutationBatch,
    required: bool,
    max_scope_entries: usize,
    stage: &'static str,
) -> Result<()> {
    let manifest_key = governed_evidence_source_claim_manifest_key(
        &batch.scope.memory_space_id,
        &batch.scope.subject_id,
    )?;
    let manifest = decode_optional_governed_doc::<GovernedEvidenceSourceClaimManifest>(
        image.json.get(&(
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            manifest_key,
        )),
        stage,
    )?;
    let Some(manifest) = manifest else {
        return if required {
            Err(Error::config(
                stage,
                "evidence source claim scope manifest is missing",
            ))
        } else {
            Ok(())
        };
    };
    manifest.validate_exact(
        &batch.scope.memory_space_id,
        &batch.scope.subject_id,
        manifest.owner_claim_bindings.clone(),
        max_scope_entries,
    )?;
    for owner_key in &manifest.owner_keys {
        let owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
            image.json.get(&(
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                owner_key.clone(),
            )),
            stage,
        )?
        .ok_or_else(|| Error::config(stage, "manifest evidence owner is missing"))?;
        validate_evidence_owner_source_ref_image(&owner, owner_key, batch, image, stage)?;
    }
    for claim_key in &manifest.claim_keys {
        let claim = decode_optional_governed_doc::<GovernedEvidenceSourceRef>(
            image.json.get(&(
                GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                claim_key.clone(),
            )),
            stage,
        )?
        .ok_or_else(|| Error::config(stage, "manifest evidence source claim is missing"))?;
        validate_evidence_source_ref_image(&claim, claim_key, batch, image, stage)?;
    }
    Ok(())
}

fn evidence_source_ref_owner_key(
    source_ref: &GovernedEvidenceSourceRef,
    source_ref_key: &str,
    batch: &StoreMutationBatch,
    stage: &'static str,
) -> Result<String> {
    if source_ref.physical_key != source_ref_key
        || source_ref.memory_space_id != batch.scope.memory_space_id
        || source_ref.mounted_subject_id != batch.scope.subject_id
        || source_ref.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
    {
        return Err(Error::config(
            stage,
            "touched evidence source claim does not match canonical typed owner scope",
        ));
    }
    scoped_governed_evidence_document_key(
        &source_ref.memory_space_id,
        &source_ref.owner_ref.owner_id,
    )
    .map_err(|error| Error::config(stage, format!("evidence source claim owner key: {error:?}")))
}

fn validate_evidence_source_ref_image(
    source_ref: &GovernedEvidenceSourceRef,
    source_ref_key: &str,
    batch: &StoreMutationBatch,
    image: &BackendTransactionState,
    stage: &'static str,
) -> Result<String> {
    let owner_key = evidence_source_ref_owner_key(source_ref, source_ref_key, batch, stage)?;
    let owner_address = (
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        owner_key.clone(),
    );
    let owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
        image.json.get(&owner_address),
        stage,
    )?
    .ok_or_else(|| Error::config(stage, "evidence source claim image owner is missing"))?;
    validate_evidence_owner_source_ref_image(&owner, &owner_key, batch, image, stage)?;
    validate_governed_evidence_source_ref(&owner, source_ref)
        .map_err(|error| Error::config(stage, format!("{error:?}")))?;
    Ok(owner_key)
}

fn validate_evidence_owner_source_ref_image(
    owner: &GovernedEvidenceDocument,
    owner_key: &str,
    batch: &StoreMutationBatch,
    image: &BackendTransactionState,
    stage: &'static str,
) -> Result<()> {
    validate_governed_evidence_document(owner).map_err(|error| {
        Error::config(stage, format!("invalid evidence owner image: {error:?}"))
    })?;
    let owner_ref = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::EvidenceDocument,
        owner.document_id.clone(),
    );
    let expected_owner_key =
        scoped_governed_evidence_document_key(&owner.memory_space_id, &owner_ref.owner_id)
            .map_err(|error| Error::config(stage, format!("evidence owner key: {error:?}")))?;
    if owner.physical_key != owner_key
        || expected_owner_key != owner_key
        || owner.memory_space_id != batch.scope.memory_space_id
        || owner.mounted_subject_id != batch.scope.subject_id
    {
        return Err(Error::config(
            stage,
            "evidence owner image does not match canonical typed owner scope",
        ));
    }
    let expected_source_ref = governed_evidence_source_ref_from_document(owner)?;
    let source_ref_address = (
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
        expected_source_ref.physical_key.clone(),
    );
    let source_ref = decode_optional_governed_doc::<GovernedEvidenceSourceRef>(
        image.json.get(&source_ref_address),
        stage,
    )?
    .ok_or_else(|| {
        Error::config(
            stage,
            "evidence owner image is missing its typed source claim",
        )
    })?;
    if source_ref.owner_ref != owner_ref {
        return Err(Error::config(
            stage,
            "evidence source claim owner ref does not close back to its owner",
        ));
    }
    validate_governed_evidence_source_ref(owner, &source_ref)
        .map_err(|error| Error::config(stage, format!("{error:?}")))
}

pub(super) fn validate_transcript_search_snapshot_closure(
    json: &BTreeMap<(String, String), serde_json::Value>,
    expected_query_message_keys: &HashSet<String>,
) -> Result<()> {
    let stage = "conversation_transcript_query_closure";
    for ((namespace, _), value) in json {
        if namespace == "conversation_transcript" {
            let record =
                bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value.clone())
                    .map_err(|error| Error::config(stage, error.to_string()))?;
            for (locator, content, message_sequence) in message_locators(&record) {
                let manifest_key = search_message_manifest_key(&locator);
                let manifest_value = json
                    .get(&(
                        TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE.to_string(),
                        manifest_key,
                    ))
                    .ok_or_else(|| {
                        Error::config(stage, "transcript message has no search manifest")
                    })?;
                let search_manifest = bm_core::compact_runtime::json::from_value::<
                    TranscriptMessageSearchManifestV1,
                >(manifest_value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
                search_manifest.validate()?;
                if search_manifest.locator != locator {
                    return Err(Error::config(
                        stage,
                        "message search manifest locator differs from transcript owner",
                    ));
                }
                let mut terms = TranscriptSearchNormalizerV1::index_terms(
                    content,
                    MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE,
                )?
                .iter()
                .map(|term| term_digest(term))
                .collect::<Vec<_>>();
                terms.compact_sort();
                terms.dedup();
                if record.redaction_state == TranscriptRedactionState::RawAvailable
                    && search_manifest.term_set_digest != term_set_digest(&terms)
                {
                    return Err(Error::config(
                        stage,
                        "message search manifest digest differs from transcript content",
                    ));
                }
                if record.redaction_state == TranscriptRedactionState::RawAvailable {
                    for digest in terms {
                        let root_value = json
                            .get(&(
                                TRANSCRIPT_SEARCH_ROOT_NAMESPACE.to_string(),
                                search_root_key(
                                    &record.key.memory_space_id,
                                    &record.subject,
                                    &digest,
                                ),
                            ))
                            .ok_or_else(|| {
                                Error::config(stage, "message search root is missing")
                            })?;
                        let root = bm_core::compact_runtime::json::from_value::<
                            TranscriptSearchPostingRootV1,
                        >(root_value.clone())
                        .map_err(|error| Error::config(stage, error.to_string()))?;
                        let mut search_bound = false;
                        for page_id in 0..root.page_count {
                            let page_value = json
                                .get(&(
                                    TRANSCRIPT_SEARCH_POSTING_NAMESPACE.to_string(),
                                    search_posting_key(
                                        &record.key.memory_space_id,
                                        &record.subject,
                                        &digest,
                                        page_id,
                                    ),
                                ))
                                .ok_or_else(|| {
                                    Error::config(stage, "search root page is missing")
                                })?;
                            let page = bm_core::compact_runtime::json::from_value::<
                                TranscriptSearchPostingPageV1,
                            >(page_value.clone())
                            .map_err(|error| Error::config(stage, error.to_string()))?;
                            search_bound |= page.locators.iter().any(|entry| {
                                entry.locator == locator
                                    && entry.message_sequence == message_sequence
                                    && entry.lifecycle_state == record.lifecycle_state
                                    && entry.redaction_state == record.redaction_state
                            });
                        }
                        if !search_bound {
                            return Err(Error::config(
                                stage,
                                "message is absent from its exact search posting",
                            ));
                        }
                    }
                }
            }
        }
        if namespace == TRANSCRIPT_SEARCH_ROOT_NAMESPACE {
            let root = bm_core::compact_runtime::json::from_value::<TranscriptSearchPostingRootV1>(
                value.clone(),
            )
            .map_err(|error| Error::config(stage, error.to_string()))?;
            root.validate()?;
            let mut entries = 0u64;
            for page_id in 0..root.page_count {
                let key = search_posting_key(
                    &root.memory_space_id,
                    &root.mounted_subject_id,
                    &root.term_digest,
                    page_id,
                );
                let page = json
                    .get(&(TRANSCRIPT_SEARCH_POSTING_NAMESPACE.to_string(), key))
                    .ok_or_else(|| Error::config(stage, "search root references a missing page"))?;
                let page = bm_core::compact_runtime::json::from_value::<
                    TranscriptSearchPostingPageV1,
                >(page.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
                page.validate_for_root(&root)?;
                if page.locators.iter().any(|entry| {
                    !expected_query_message_keys
                        .contains(&search_message_manifest_key(&entry.locator))
                }) {
                    return Err(Error::config(
                        stage,
                        "search posting contains a non-indexable transcript message",
                    ));
                }
                entries =
                    entries.saturating_add(u64::try_from(page.locators.len()).unwrap_or(u64::MAX));
            }
            if entries != root.entry_count {
                return Err(Error::config(
                    stage,
                    "search root entry count differs from pages",
                ));
            }
        }
        if namespace == TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE {
            let manifest = bm_core::compact_runtime::json::from_value::<
                TranscriptMessageSearchManifestV1,
            >(value.clone())
            .map_err(|error| Error::config(stage, error.to_string()))?;
            manifest.validate()?;
            if !expected_query_message_keys
                .contains(&search_message_manifest_key(&manifest.locator))
            {
                return Err(Error::config(
                    stage,
                    "search manifest belongs to a non-indexable transcript message",
                ));
            }
            let day = manifest.locator.observed_at / 86_400;
            if !json.contains_key(&(
                TRANSCRIPT_TIME_ROOT_NAMESPACE.to_string(),
                time_root_key(
                    &manifest.locator.key,
                    &manifest.locator.mounted_subject_id,
                    day,
                ),
            )) {
                return Err(Error::config(
                    stage,
                    "message search manifest has no time root",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn validate_snapshot_evidence_documents(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let mut evidence_documents = BTreeMap::new();
    let mut evidence_source_claims = BTreeMap::new();
    let mut evidence_claim_manifests = BTreeMap::new();
    for doc in &snapshot.json_docs {
        if doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            let document = bm_core::compact_runtime::json::from_value::<GovernedEvidenceDocument>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
            validate_governed_evidence_document(&document)
                .map_err(|error| Error::config("store_snapshot_import", format!("{error:?}")))?;
            if document.physical_key != doc.key {
                return Err(Error::config(
                    "store_snapshot_import",
                    "evidence document snapshot key mismatch",
                ));
            }
            evidence_documents.insert(document.physical_key.clone(), document);
        } else if doc.namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE {
            let source_claim = bm_core::compact_runtime::json::from_value::<
                GovernedEvidenceSourceRef,
            >(doc.value.clone())
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
            if source_claim.physical_key != doc.key {
                return Err(Error::config(
                    "store_snapshot_import",
                    "evidence source claim snapshot key mismatch",
                ));
            }
            evidence_source_claims.insert(source_claim.physical_key.clone(), source_claim);
        } else if doc.namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE {
            let manifest = bm_core::compact_runtime::json::from_value::<
                GovernedEvidenceSourceClaimManifest,
            >(doc.value.clone())
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
            if manifest.physical_key != doc.key {
                return Err(Error::config(
                    "store_snapshot_import",
                    "evidence source claim manifest snapshot key mismatch",
                ));
            }
            evidence_claim_manifests.insert(
                (
                    manifest.memory_space_id.clone(),
                    manifest.mounted_subject_id.clone(),
                ),
                manifest,
            );
        }
    }
    for document in evidence_documents.values() {
        let expected_claim = governed_evidence_source_ref_from_document(document)
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
        let Some(source_claim) = evidence_source_claims.get(&expected_claim.physical_key) else {
            return Err(Error::config(
                "store_snapshot_import",
                "evidence document snapshot is missing source claim",
            ));
        };
        validate_governed_evidence_source_ref(document, source_claim)
            .map_err(|error| Error::config("store_snapshot_import", format!("{error:?}")))?;
    }
    for source_claim in evidence_source_claims.values() {
        let owner_key = scoped_governed_evidence_document_key(
            &source_claim.memory_space_id,
            &source_claim.owner_ref.owner_id,
        )
        .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
        let Some(document) = evidence_documents.get(&owner_key) else {
            return Err(Error::config(
                "store_snapshot_import",
                "evidence source claim snapshot owner is missing",
            ));
        };
        validate_governed_evidence_source_ref(document, source_claim)
            .map_err(|error| Error::config("store_snapshot_import", format!("{error:?}")))?;
    }
    let mut evidence_scopes = BTreeSet::new();
    evidence_scopes.extend(evidence_documents.values().map(|document| {
        (
            document.memory_space_id.clone(),
            document.mounted_subject_id.clone(),
        )
    }));
    evidence_scopes.extend(evidence_source_claims.values().map(|claim| {
        (
            claim.memory_space_id.clone(),
            claim.mounted_subject_id.clone(),
        )
    }));
    evidence_scopes.extend(evidence_claim_manifests.keys().cloned());
    for (memory_space_id, mounted_subject_id) in evidence_scopes {
        let manifest = evidence_claim_manifests
            .get(&(memory_space_id.clone(), mounted_subject_id.clone()))
            .ok_or_else(|| {
                Error::config(
                    "store_snapshot_import",
                    "evidence source claim scope manifest is missing",
                )
            })?;
        let bindings = evidence_documents
            .values()
            .filter(|document| {
                document.memory_space_id == memory_space_id
                    && document.mounted_subject_id == mounted_subject_id
            })
            .map(|document| {
                let expected = governed_evidence_source_ref_from_document(document)?;
                let claim = evidence_source_claims.get(&expected.physical_key).ok_or_else(|| {
                    Error::config(
                        "store_snapshot_import",
                        "manifest evidence owner is missing its exact claim",
                    )
                })?;
                crate::store_internal::schema::GovernedEvidenceOwnerClaimBinding::from_document_claim(
                    document,
                    claim,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        manifest.validate_exact(
            &memory_space_id,
            &mounted_subject_id,
            bindings,
            capacity.kv_max_entries,
        )?;
    }
    Ok(())
}
