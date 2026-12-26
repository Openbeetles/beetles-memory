use super::*;
use bm_core::memory::*;

pub(super) fn collect(
    scratch: &Connection,
    kind: Kind,
    ns: &str,
    key: &str,
    value: &Value,
) -> Result<()> {
    let insert = |space: &str, subject: &str, ns: &str, key: &str| -> Result<()> {
        scratch
            .prepare_cached("INSERT OR IGNORE INTO factual_topology VALUES(?1,?2,?3,?4)")
            .and_then(|mut q| q.execute([space, subject, ns, key]))
            .map_err(io)?;
        Ok(())
    };
    let owner = match kind {
        Kind::LongTermHeadManifest | Kind::LongTermVersionMaterial => {
            Some(typed::<GovernedMemoryOwnerRef>(
                value
                    .get("owner_ref")
                    .cloned()
                    .ok_or_else(|| invalid("missing_factual_owner"))?,
            )?)
        }
        Kind::GovernedEvidenceDocument => Some(GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            value
                .get("document_id")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("missing_evidence_owner"))?,
        )),
        _ => None,
    };
    if let Some(owner) = owner {
        for (space, subject) in platform::factual_subjects(ns, value)? {
            scratch
                .prepare_cached("INSERT OR IGNORE INTO factual_scope_owners VALUES(?1,?2,?3,?4)")
                .and_then(|mut q| {
                    q.execute(params![
                        space,
                        subject,
                        owner.owner_plane.as_str(),
                        owner.owner_id
                    ])
                })
                .map_err(io)?;
        }
    } else if matches!(
        kind,
        Kind::MemoryFacetIndex
            | Kind::MemoryFacetPosting
            | Kind::MemoryGraphManifest
            | Kind::MemoryGraphRevision
            | Kind::MemoryGraphNodeMembership
            | Kind::MemoryGraphEdgeMembership
            | Kind::MemoryGraphBacklinkMembership
            | Kind::MemoryGraphRecallIndex
    ) {
        for (space, subject) in platform::factual_subjects(ns, value)? {
            insert(&space, &subject, ns, key)?;
            let doc = match kind {
                Kind::MemoryGraphNodeMembership => Some(MEMORY_GRAPH_NODE_NAMESPACE),
                Kind::MemoryGraphEdgeMembership => Some(MEMORY_GRAPH_EDGE_NAMESPACE),
                Kind::MemoryGraphBacklinkMembership => Some(MEMORY_GRAPH_BACKLINK_NAMESPACE),
                _ => None,
            };
            if let Some(doc) = doc {
                let target = value
                    .get("document_key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("missing_graph_membership_document_key"))?;
                insert(&space, &subject, doc, target)?;
            }
        }
    }
    Ok(())
}
struct Reader<'a> {
    data: &'a Connection,
    index: &'a Connection,
    capacity: StoreCapacityBudget,
    space: &'a str,
    subject: &'a str,
}
impl platform::FactualSnapshotAuthority for Reader<'_> {
    fn scope(&self) -> (&str, &str) {
        (self.space, self.subject)
    }
    fn extend_owners(
        &self,
        space: &str,
        subject: &str,
        owners: &mut BTreeSet<GovernedMemoryOwnerRef>,
    ) -> Result<()> {
        let mut q=self.index.prepare_cached("SELECT plane,owner FROM factual_scope_owners WHERE space=?1 AND subject=?2 ORDER BY plane,owner").map_err(io)?;
        let mut rows = q.query([space, subject]).map_err(io)?;
        while let Some(row) = rows.next().map_err(io)? {
            let plane: String = row.get(0).map_err(io)?;
            let plane = if plane == GovernedMemoryOwnerPlane::LongTerm.as_str() {
                GovernedMemoryOwnerPlane::LongTerm
            } else if plane == GovernedMemoryOwnerPlane::EvidenceDocument.as_str() {
                GovernedMemoryOwnerPlane::EvidenceDocument
            } else {
                return Err(invalid("unsupported_topology_owner_plane"));
            };
            owners.insert(GovernedMemoryOwnerRef::new(
                plane,
                row.get::<_, String>(1).map_err(io)?,
            ));
            if owners.len() > self.capacity.kv_max_entries {
                return Err(cell::VerificationImage::full());
            }
        }
        Ok(())
    }
    fn owner_state(
        &self,
        space: &str,
        owner: &GovernedMemoryOwnerRef,
    ) -> Result<BackendTransactionState> {
        let mut image = cell::VerificationImage::new(self.data, self.capacity);
        if owner.owner_plane == GovernedMemoryOwnerPlane::LongTerm {
            let head = (
                schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                long_term_version_head_key(space, space, owner)?,
            );
            image.read(head.clone())?;
            if let Some(v) = image.state.json.get(&head) {
                let h: LongTermMemoryHeadManifest = typed(v.clone())?;
                if h.terminal_transition_ref.is_none() {
                    let material = (
                        schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                        long_term_version_material_key(space, space, owner, h.current_revision)?,
                    );
                    image.read(material)?;
                    image.follow(|ns, v| {
                        if ns == schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
                            platform::long_term_source_dependency_addresses_with_decoded(
                                ns,
                                v,
                                &mut Default::default(),
                            )
                            .map(|(addresses, _, _)| addresses)
                        } else {
                            Ok(Vec::new())
                        }
                    })?;
                }
            }
        } else {
            let key = scoped_governed_evidence_document_key(space, &owner.owner_id)?;
            image.read((GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(), key))?;
        }
        Ok(image.state)
    }
}
pub(super) fn verify(
    db: &Connection,
    index: &Connection,
    capacity: StoreCapacityBudget,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    for ns in [
        MEMORY_GRAPH_NODE_NAMESPACE,
        MEMORY_GRAPH_EDGE_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
    ] {
        visit_keys(db, ns, checkpoint, |key| {
            let claimed: bool = index
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM factual_topology WHERE ns=?1 AND key=?2)",
                )
                .and_then(|mut q| q.query_row([ns, key], |r| r.get(0)))
                .map_err(io)?;
            if !claimed {
                return Err(invalid("graph_document_missing_from_membership"));
            }
            Ok(())
        })?;
    }
    let mut scopes=index.prepare_cached("SELECT space,subject FROM factual_topology UNION SELECT space,subject FROM factual_scope_owners ORDER BY 1,2").map_err(io)?;
    let mut rows = scopes.query([]).map_err(io)?;
    while let Some(row) = rows.next().map_err(io)? {
        let (space, subject): (String, String) = (row.get(0).map_err(io)?, row.get(1).map_err(io)?);
        let source = Reader {
            data: db,
            index,
            capacity,
            space: &space,
            subject: &subject,
        };
        let mut image = cell::VerificationImage::new(db, capacity);
        let mut members = index
            .prepare_cached(
                "SELECT ns,key FROM factual_topology WHERE space=?1 AND subject=?2 ORDER BY ns,key",
            )
            .map_err(io)?;
        let mut selections = members.query([&space, &subject]).map_err(io)?;
        while let Some(row) = selections.next().map_err(io)? {
            image.read((row.get(0).map_err(io)?, row.get(1).map_err(io)?))?;
        }
        platform::validate_snapshot_topology(&image.state.json, Some(&source))?;
        checkpoint()?;
    }
    Ok(())
}
