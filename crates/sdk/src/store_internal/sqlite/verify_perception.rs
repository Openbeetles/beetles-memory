//! Verify each visual authority with its exact incoming and outgoing sources.
//! The incoming inventory is derived independently of the stored reverse root.
use super::*;
use crate::store_internal::{error::SqliteVerificationReport, perception::*, schema};
use bm_core::memory::{
    LongTermMemoryVersionMaterial, PerceptionEpisodeSourceRef, SubjectSoulScopeManifestV1,
    SubjectSoulSourceRefV1, TranscriptTurnHeader,
};

const STAGE: &str = "sqlite_store_verify";
const TURN: &str =
    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
const MATERIAL: &str = schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use super::perception_scope::NAMESPACES as PRIMARY;

pub(super) fn owns(namespace: &str) -> bool {
    PRIMARY.contains(&namespace)
}
fn io(e: rusqlite::Error) -> Error {
    Error::storage(STAGE, e)
}
fn typed<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value(v.clone())
        .map_err(|e| Error::config(STAGE, e.to_string()))
}
fn episode_key(source: &PerceptionEpisodeSourceRef) -> Result<String> {
    perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )
}

/// The temporary database contains addresses and counts only. It is shared by all
/// passes of portable disclosure. Offline inspection uses an OS-owned temporary file.
pub(super) struct Sources<'a> {
    pub(super) db: &'a Connection,
    index: &'a Connection,
    capacity: StoreCapacityBudget,
}
impl<'a> Sources<'a> {
    pub(super) fn collect(
        db: &'a Connection,
        index: &'a Connection,
        capacity: StoreCapacityBudget,
        scoped: bool,
        checkpoint: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Self> {
        let sources = Self {
            db,
            index,
            capacity,
        };
        index.execute_batch("CREATE TABLE IF NOT EXISTS visual_checks(ns TEXT,key TEXT,PRIMARY KEY(ns,key)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS visual_incoming(episode TEXT,ns TEXT,key TEXT,PRIMARY KEY(episode,ns,key)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS visual_identities(identity TEXT,episode TEXT,PRIMARY KEY(identity,episode)) WITHOUT ROWID;
          DELETE FROM visual_checks; DELETE FROM visual_incoming; DELETE FROM visual_identities;").map_err(io)?;
        let mut visited = 0usize;
        let mut seed = |ns: &str, key: String| -> Result<()> {
            index
                .prepare_cached("INSERT OR IGNORE INTO visual_checks VALUES(?1,?2)")
                .and_then(|mut s| s.execute([ns, &key]))
                .map_err(io)?;
            if ns == PERCEPTION_EPISODE_NAMESPACE || ns == TURN || ns == MATERIAL {
                if let Some(value) = cell::json(db, ns, &key, capacity.snapshot_max_bytes, STAGE)? {
                    sources.index_owner(ns, &key, &value)?;
                }
            }
            visited += 1;
            if visited % 64 == 0 {
                checkpoint()?;
            }
            Ok(())
        };
        for ns in PRIMARY {
            let mut q = db
                .prepare_cached("SELECT key FROM bm_kv WHERE namespace=?1 ORDER BY key")
                .map_err(io)?;
            let mut rows = q.query([*ns]).map_err(io)?;
            while let Some(row) = rows.next().map_err(io)? {
                seed(ns, row.get(0).map_err(io)?)?;
            }
        }
        for (ns,predicate) in [(TURN,"json_array_length(value_json,'$.perception_source_uses')>0 OR json_type(value_json,'$.external_content_manifest')='object'"),(MATERIAL,"json_array_length(value_json,'$.governed_content.perception_sources')>0")] {
            let sql=if scoped {"SELECT key FROM visual_members WHERE namespace=?1 ORDER BY key".into()} else {format!("SELECT key FROM bm_kv WHERE namespace=?1 AND json_valid(value_json) AND ({predicate}) ORDER BY key")};
            let mut q=db.prepare_cached(&sql).map_err(io)?;
            let mut rows=q.query([ns]).map_err(io)?;
            while let Some(row)=rows.next().map_err(io)? {seed(ns,row.get(0).map_err(io)?)?;}
        }
        let mut soul = db
            .prepare_cached("SELECT key FROM bm_kv WHERE namespace=?1 ORDER BY key")
            .map_err(io)?;
        let mut rows = soul
            .query([schema::SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE])
            .map_err(io)?;
        while let Some(row) = rows.next().map_err(io)? {
            let key: String = row.get(0).map_err(io)?;
            if let Some(value) = cell::json(
                db,
                schema::SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                &key,
                capacity.snapshot_max_bytes,
                STAGE,
            )? {
                let manifest: SubjectSoulScopeManifestV1 = typed(&value)?;
                for entry in &manifest.entries {
                    for lineage in &entry.source_lineage {
                        if let SubjectSoulSourceRefV1::Perception(source) = lineage {
                            let episode = episode_key(source)?;
                            sources.incoming(
                                &episode,
                                schema::SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                                &key,
                            )?;
                            sources.incoming(
                                &episode,
                                schema::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                                &key,
                            )?;
                            sources.incoming(&episode, &entry.namespace, &entry.physical_key)?;
                        }
                    }
                }
            }
            checkpoint()?;
        }
        checkpoint()?;
        Ok(sources)
    }
    fn incoming(&self, episode: &str, ns: &str, key: &str) -> Result<()> {
        self.index
            .prepare_cached("INSERT OR IGNORE INTO visual_incoming VALUES(?1,?2,?3)")
            .and_then(|mut s| s.execute([episode, ns, key]))
            .map_err(io)?;
        Ok(())
    }
    fn index_owner(&self, ns: &str, key: &str, value: &Value) -> Result<()> {
        if ns == PERCEPTION_EPISODE_NAMESPACE {
            let ep: PerceptionEpisodeEvidenceV1 = typed(value)?;
            let identity = perception_source_fence_key(
                &ep.memory_space_id,
                &ep.subject_id,
                ep.relationship_id.as_deref(),
                &ep.source,
            )?;
            self.index
                .prepare_cached("INSERT INTO visual_identities VALUES(?1,?2)")
                .and_then(|mut s| s.execute([&identity, key]))
                .map_err(io)?;
        } else if ns == TURN {
            let header: TranscriptTurnHeader = typed(value)?;
            for usage in header.perception_source_uses {
                self.incoming(&episode_key(&usage.source)?, ns, key)?;
            }
        } else if ns == MATERIAL {
            let material: LongTermMemoryVersionMaterial = typed(value)?;
            for source in material.governed_content.perception_sources {
                self.incoming(&episode_key(&source)?, ns, key)?;
            }
        }
        Ok(())
    }
    pub(super) fn expected(
        &self,
        key: &str,
        episode: &PerceptionEpisodeEvidenceV1,
        soul: &BackendTransactionState,
        checkpoint: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bm_core::memory::PerceptionSourceDependentsRootV1> {
        let mut expected = EpisodeDependents::new(episode)?;
        let mut q=self.index.prepare_cached("SELECT ns,key FROM visual_incoming WHERE episode=?1 AND ns IN (?2,?3) ORDER BY ns,key").map_err(io)?;
        let mut rows = q.query([key, TURN, MATERIAL]).map_err(io)?;
        let mut visited = 0usize;
        while let Some(row) = rows.next().map_err(io)? {
            let address: (String, String) = (row.get(0).map_err(io)?, row.get(1).map_err(io)?);
            let mut owner = cell::VerificationImage::new(self.db, self.capacity);
            owner.read(address.clone())?;
            owner.follow(perception_transaction_dependency_addresses)?;
            if let Some(value) = owner.state.json.get(&address) {
                expected.observe(&address.0, &address.1, value, &owner.state)?;
            }
            visited += 1;
            if visited % 32 == 0 {
                checkpoint()?;
            }
        }
        expected.finish(soul)
    }
    pub(super) fn count(&self, identity: &str) -> Result<u64> {
        self.index
            .prepare_cached("SELECT count(*) FROM visual_identities WHERE identity=?1")
            .and_then(|mut q| q.query_row([identity], |r| r.get::<_, i64>(0)))
            .map(|n| n as u64)
            .map_err(io)
    }
    pub(super) fn visit(
        &self,
        only_episodes: bool,
        checkpoint: &mut dyn FnMut() -> Result<()>,
        mut inspect: impl FnMut(
            &str,
            &str,
            cell::VerificationImage<'_>,
            &mut dyn FnMut() -> Result<()>,
        ) -> Result<()>,
    ) -> Result<()> {
        let mut q = self
            .index
            .prepare_cached(
                "SELECT ns,key FROM visual_checks WHERE (?1 IS NULL OR ns=?1) ORDER BY ns,key",
            )
            .map_err(io)?;
        let mut rows = q
            .query([only_episodes.then_some(PERCEPTION_EPISODE_NAMESPACE)])
            .map_err(io)?;
        let mut visited = 0usize;
        while let Some(row) = rows.next().map_err(io)? {
            let (ns, key): (String, String) = (row.get(0).map_err(io)?, row.get(1).map_err(io)?);
            let mut image = cell::VerificationImage::new(self.db, self.capacity);
            image.read((ns.clone(), key.clone()))?;
            // The disclosure pass can remove protected sources between passes.
            if !image.state.json.contains_key(&(ns.clone(), key.clone())) {
                continue;
            }
            if ns == PERCEPTION_EPISODE_NAMESPACE {
                for n in [
                    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
                    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                ] {
                    image.read((n.into(), key.clone()))?;
                }
                let mut refs=self.index.prepare_cached("SELECT ns,key FROM visual_incoming WHERE episode=?1 AND ns NOT IN (?2,?3) ORDER BY ns,key").map_err(io)?;
                let mut incoming = refs.query([key.as_str(), TURN, MATERIAL]).map_err(io)?;
                while let Some(refrow) = incoming.next().map_err(io)? {
                    image.read((refrow.get(0).map_err(io)?, refrow.get(1).map_err(io)?))?;
                }
            } else if matches!(
                ns.as_str(),
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                    | PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE
                    | PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE
            ) {
                image.read((PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()))?;
            } else if ns == MATERIAL {
                let material: LongTermMemoryVersionMaterial =
                    typed(&image.state.json[&(ns.clone(), key.clone())])?;
                for source in material.governed_content.perception_sources {
                    image.read((PERCEPTION_EPISODE_NAMESPACE.into(), episode_key(&source)?))?;
                }
            }
            image.follow(|ns, value| {
                let mut addresses = perception_transaction_dependency_addresses(ns, value)?;
                if ns == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE {
                    addresses.retain(|(n, _)| n != TURN && n != MATERIAL);
                }
                Ok(addresses)
            })?;
            inspect(&ns, &key, image, checkpoint)?;
            visited += 1;
            if visited % 32 == 0 {
                checkpoint()?;
            }
        }
        checkpoint()
    }
}

pub(super) fn inspect(
    db: &Connection,
    capacity: StoreCapacityBudget,
    report: &mut SqliteVerificationReport,
) -> Result<bool> {
    let scratch = Connection::open("").map_err(io)?;
    scratch
        .execute_batch("PRAGMA journal_mode=OFF;PRAGMA cache_size=-1024;")
        .map_err(io)?;
    let mut complete = true;
    let result = (|| {
        let owners = Sources::collect(db, &scratch, capacity, false, &mut || Ok(()))?;
        owners.visit(false, &mut || Ok(()), |ns, key, image, checkpoint| {
            let mut media_row = None;
            let result = validate_perception_graph_at(
                &image.state,
                Some((ns, key)),
                |identity, _| owners.count(identity),
                |key, ep, soul| owners.expected(key, ep, soul, checkpoint),
                |owner| {
                    let bytes = cell::blob_with_limit(
                        db,
                        PERCEPTION_MEDIA_NAMESPACE,
                        &owner.key,
                        image.bytes_left,
                        STAGE,
                        cell::VerificationImage::full,
                    )?;
                    let result = verify_media_content(owner, bytes.as_deref());
                    if result.is_err() && bytes.is_some() {
                        media_row = Some(
                            db.query_row(
                                "SELECT rowid FROM bm_blob WHERE namespace=?1 AND key=?2",
                                params![PERCEPTION_MEDIA_NAMESPACE, &owner.key],
                                |r| r.get(0),
                            )
                            .map_err(io)?,
                        );
                    }
                    result
                },
            );
            match result {
                Ok(()) => Ok(()),
                Err(e @ (Error::Storage { .. } | Error::Io { .. })) => Err(e),
                Err(e) => {
                    if e.stage() == verify_stream::UNVERIFIED_DOMAIN {
                        complete = false;
                    }
                    verify::finding(
                        report,
                        e.stage(),
                        Some(if media_row.is_some() {
                            PERCEPTION_MEDIA_NAMESPACE
                        } else {
                            ns
                        }),
                        media_row,
                        false,
                    );
                    Ok(())
                }
            }
        })
    })();
    match result {
        Ok(()) => Ok(complete),
        Err(e @ (Error::Storage { .. } | Error::Io { .. })) => Err(e),
        Err(e) => {
            verify::finding(
                report,
                e.stage(),
                Some(PERCEPTION_EPISODE_NAMESPACE),
                None,
                false,
            );
            Ok(e.stage() != verify_stream::UNVERIFIED_DOMAIN && complete)
        }
    }
}
