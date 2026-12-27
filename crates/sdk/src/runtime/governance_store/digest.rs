//! Canonical precondition identity, deduplication, and deterministic mutation hashing
//! for `governance_store` without requiring `Serialize` on `storage::types`.

use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::storage::types::{Mutation, Precondition};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum PreconditionKind {
    JsonDoc,
    JsonPrefix,
    Blob,
}

pub(crate) fn precondition_identity(p: &Precondition) -> (PreconditionKind, &str, &str) {
    match p {
        Precondition::JsonAbsent { namespace, key }
        | Precondition::JsonExact { namespace, key, .. } => {
            (PreconditionKind::JsonDoc, namespace.as_str(), key.as_str())
        }
        Precondition::JsonPrefixCount {
            namespace, prefix, ..
        } => (
            PreconditionKind::JsonPrefix,
            namespace.as_str(),
            prefix.as_str(),
        ),
        Precondition::BlobAbsent { namespace, key }
        | Precondition::BlobExactSha256 { namespace, key, .. } => {
            (PreconditionKind::Blob, namespace.as_str(), key.as_str())
        }
    }
}

pub(super) fn precondition_namespace(p: &Precondition) -> &str {
    match p {
        Precondition::JsonAbsent { namespace, .. }
        | Precondition::JsonExact { namespace, .. }
        | Precondition::JsonPrefixCount { namespace, .. }
        | Precondition::BlobAbsent { namespace, .. }
        | Precondition::BlobExactSha256 { namespace, .. } => namespace.as_str(),
    }
}

pub(crate) fn merge_preconditions_with_stage(
    target: &mut Vec<Precondition>,
    incoming: impl IntoIterator<Item = Precondition>,
    stage: &'static str,
) -> Result<()> {
    for next in incoming {
        let next_id = precondition_identity(&next);
        match target
            .iter()
            .find(|cur| precondition_identity(cur) == next_id)
        {
            Some(existing) if existing == &next => {}
            Some(_) => {
                return Err(Error::conflict(
                    stage,
                    "memory plan contains conflicting preconditions",
                ));
            }
            None => target.push(next),
        }
    }
    Ok(())
}

pub(super) fn merge_preconditions(
    target: &mut Vec<Precondition>,
    incoming: impl IntoIterator<Item = Precondition>,
) -> Result<()> {
    merge_preconditions_with_stage(target, incoming, "post_turn_governance_complete")
}

fn feed_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn feed_mutation(hasher: &mut Sha256, mutation: &Mutation, stage: &'static str) -> Result<()> {
    match mutation {
        Mutation::PutJson {
            namespace,
            key,
            value,
        } => {
            hasher.update([1u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
            let encoded = bm_core::compact_runtime::json::to_vec(value)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            feed_bytes(hasher, &encoded);
        }
        Mutation::DeleteJson { namespace, key } => {
            hasher.update([2u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
        }
        Mutation::DeleteJsonIfPresent { namespace, key } => {
            hasher.update([3u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
        }
        Mutation::PutBlob {
            namespace,
            key,
            bytes,
        } => {
            hasher.update([4u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
            feed_bytes(hasher, bytes);
        }
        Mutation::DeleteBlob { namespace, key } => {
            hasher.update([5u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
        }
        Mutation::DeleteBlobIfPresent { namespace, key } => {
            hasher.update([6u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
        }
        Mutation::AppendEvent(event) => {
            hasher.update([7u8]);
            let encoded = bm_core::compact_runtime::json::to_vec(event)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            feed_bytes(hasher, &encoded);
        }
        Mutation::DeleteEventIfPresent { event_id } => {
            hasher.update([8u8]);
            feed_bytes(hasher, event_id.as_bytes());
        }
    }
    Ok(())
}

fn feed_precondition(
    hasher: &mut Sha256,
    precondition: &Precondition,
    stage: &'static str,
) -> Result<()> {
    match precondition {
        Precondition::JsonAbsent { namespace, key } => {
            hasher.update([11u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
        }
        Precondition::JsonExact {
            namespace,
            key,
            expected,
        } => {
            hasher.update([12u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
            let encoded = bm_core::compact_runtime::json::to_vec(expected)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            feed_bytes(hasher, &encoded);
        }
        Precondition::JsonPrefixCount {
            namespace,
            prefix,
            expected_count,
        } => {
            hasher.update([13u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, prefix.as_bytes());
            hasher.update((*expected_count as u64).to_be_bytes());
        }
        Precondition::BlobAbsent { namespace, key } => {
            hasher.update([14u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
        }
        Precondition::BlobExactSha256 {
            namespace,
            key,
            expected_sha256,
        } => {
            hasher.update([15u8]);
            feed_bytes(hasher, namespace.as_bytes());
            feed_bytes(hasher, key.as_bytes());
            feed_bytes(hasher, expected_sha256);
        }
    }
    Ok(())
}

pub(crate) fn hash_mutations(mutations: &[Mutation], stage: &'static str) -> Result<String> {
    let mut hasher = Sha256::new();
    feed_bytes(&mut hasher, b"bm.governance.mutations.v1");
    hasher.update((mutations.len() as u64).to_be_bytes());
    for mutation in mutations {
        feed_mutation(&mut hasher, mutation, stage)?;
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

pub(crate) fn hash_mutations_and_preconditions(
    mutations: &[Mutation],
    preconditions: &[Precondition],
    stage: &'static str,
) -> Result<String> {
    let mut hasher = Sha256::new();
    feed_bytes(&mut hasher, b"bm.governance.mutation_plan.v1");
    hasher.update((mutations.len() as u64).to_be_bytes());
    for mutation in mutations {
        feed_mutation(&mut hasher, mutation, stage)?;
    }
    hasher.update((preconditions.len() as u64).to_be_bytes());
    for precondition in preconditions {
        feed_precondition(&mut hasher, precondition, stage)?;
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}
