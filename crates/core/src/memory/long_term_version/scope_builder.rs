//! Assemble the same canonical scope digest from independently validated transition components.
use super::*;

pub struct LongTermMemoryVersionScopeBuilder<'a> {
    memory_space_id: &'a str,
    factual_owner_id: &'a str,
    manifest_revision: u64,
    max_retained: usize,
    heads: Vec<LongTermMemoryHeadManifest>,
    materials: Vec<(GovernedMemoryOwnerRef, u64, String)>,
    transitions: Vec<GovernedOwnerTransition>,
    transition_bindings: Vec<LongTermMemoryVersionTransitionBinding>,
    purged_successor_owners: BTreeSet<GovernedMemoryOwnerRef>,
}
impl<'a> LongTermMemoryVersionScopeBuilder<'a> {
    pub fn new(
        memory_space_id: &'a str,
        factual_owner_id: &'a str,
        manifest_revision: u64,
        max_retained: usize,
    ) -> Result<Self> {
        if !validate_scope_closure(
            memory_space_id,
            factual_owner_id,
            &[],
            &[],
            &[],
            max_retained,
            &[],
        )
        .accepted
            || manifest_revision == 0
        {
            return Err(Error::config_code(
                "long_term_version_scope_manifest",
                "invalid_scope_or_revision",
            ));
        }
        Ok(Self {
            memory_space_id,
            factual_owner_id,
            manifest_revision,
            max_retained,
            heads: Vec::new(),
            materials: Vec::new(),
            transitions: Vec::new(),
            transition_bindings: Vec::new(),
            purged_successor_owners: BTreeSet::new(),
        })
    }
    /// Cross-owner successors must appear in the same component as their predecessor
    /// unless represented by a verified purged cross-owner successor proof.
    pub fn observe_component(
        &mut self,
        heads: &[LongTermMemoryHeadManifest],
        materials: &[LongTermMemoryVersionMaterial],
        transitions: &[GovernedOwnerTransition],
        transition_bindings: &[LongTermMemoryVersionTransitionBinding],
        purged_successors: &[VerifiedPurgedCrossOwnerSuccessor],
    ) -> Result<()> {
        let checked = validate_scope_closure(
            self.memory_space_id,
            self.factual_owner_id,
            heads,
            materials,
            transitions,
            self.max_retained,
            purged_successors,
        );
        if !checked.accepted {
            return Err(Error::config(
                "long_term_version_scope_manifest",
                format!("scope closure rejected: {:?}", checked.failures),
            ));
        }
        self.heads.extend_from_slice(heads);
        self.materials.extend(materials.iter().map(|m| {
            (
                m.owner_ref.clone(),
                m.owner_revision,
                m.content_digest.clone(),
            )
        }));
        self.transitions.extend_from_slice(transitions);
        self.transition_bindings
            .extend_from_slice(transition_bindings);
        for proof in purged_successors {
            self.purged_successor_owners
                .insert(proof.successor().owner_ref.clone());
        }
        Ok(())
    }
    pub fn finish(self) -> Result<LongTermMemoryVersionScopeManifest> {
        let memory_space_id = self.memory_space_id;
        let factual_owner_id = self.factual_owner_id;
        let manifest_revision = self.manifest_revision;
        let mut head_bindings = self
            .heads
            .iter()
            .map(LongTermMemoryVersionHeadBinding::from_head)
            .collect::<Result<Vec<_>>>()?;
        head_bindings.compact_sort();
        if head_bindings
            .windows(2)
            .any(|pair| pair[0].owner_ref == pair[1].owner_ref)
            || head_bindings
                .iter()
                .any(|binding| self.purged_successor_owners.contains(&binding.owner_ref))
        {
            return Err(Error::config(
                "long_term_version_scope_manifest",
                "scope contains duplicate or purged-colliding head bindings",
            ));
        }

        let mut transition_bindings = self.transition_bindings;
        transition_bindings.compact_sort();
        if transition_bindings.len() != self.transitions.len()
            || transition_bindings.windows(2).any(|pair| {
                pair[0].predecessor == pair[1].predecessor
                    || pair[0].control_revision_physical_key
                        == pair[1].control_revision_physical_key
            })
        {
            return Err(Error::config(
                "long_term_version_scope_manifest",
                "transition bindings must be an exact unique set",
            ));
        }
        let transitions_by_predecessor = self
            .transitions
            .iter()
            .map(|transition| (transition.predecessor.clone(), transition))
            .collect_btree_map();
        if transitions_by_predecessor.len() != self.transitions.len()
            || transition_bindings.iter().any(|binding| {
                transitions_by_predecessor
                    .get(&binding.predecessor)
                    .is_none_or(|transition| binding.validate_for(transition).is_err())
            })
        {
            return Err(Error::config(
                "long_term_version_scope_manifest",
                "transition bindings differ from the exact transition closure",
            ));
        }

        let head_count = bounded_count("head_count", self.heads.len())?;
        let material_count = bounded_count("material_count", self.materials.len())?;
        let transition_count = bounded_count("transition_count", self.transitions.len())?;
        let closure_digest = scope_closure_digest(
            memory_space_id,
            factual_owner_id,
            manifest_revision,
            head_count,
            material_count,
            transition_count,
            &head_bindings,
            &transition_bindings,
        )?;
        Ok(LongTermMemoryVersionScopeManifest {
            schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
            physical_key: long_term_version_scope_manifest_key(memory_space_id, factual_owner_id)?,
            memory_space_id: memory_space_id.to_owned(),
            factual_owner_id: factual_owner_id.to_owned(),
            manifest_revision,
            head_bindings,
            transition_bindings,
            head_count,
            material_count,
            transition_count,
            closure_digest,
        })
    }
}
