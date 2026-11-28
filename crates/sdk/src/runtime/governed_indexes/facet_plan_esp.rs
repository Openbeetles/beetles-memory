use super::*;

pub(crate) const FACET_INDEX_COMPILED: bool = false;

pub(crate) fn plan_governed_owner_facet_index_changes(
    _store_platform: &dyn RuntimeKnownJsonRead,
    _memory_space_id: &str,
    _changes: BTreeMap<GovernedMemoryOwnerRef, Option<Box<MemoryFacetIndexDoc>>>,
    _facet_scope_id: &str,
) -> Result<MemoryStoreMutationPlan> {
    Ok(MemoryStoreMutationPlan::default())
}
