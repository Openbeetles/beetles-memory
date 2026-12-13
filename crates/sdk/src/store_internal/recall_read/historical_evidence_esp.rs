#![allow(dead_code)]
use std::collections::BTreeMap;

use bm_core::memory::{
    GovernedMemoryOwnerRef, LongTermHistoricalRecallAuthority, LongTermMemoryVersionReadProjection,
};
use bm_core::{Error, Result};

use super::{RecallImmutableReadContext, RecallReadView};

impl<'a> RecallImmutableReadContext<'a> {
    pub(crate) fn materialize_long_term_historical_scope(
        &mut self,
        _memory_space_id: &str,
        _mounted_subject_id: &str,
        _max_retained_revisions_per_owner: usize,
        _max_distinct_owners: usize,
        _max_as_of_candidates: usize,
    ) -> Result<bool> {
        Err(Error::config_code(
            "governed_historical_recall",
            "unsupported_plane_on_esp",
        ))
    }

    pub(crate) fn select_long_term_owner_as_of(
        &mut self,
        _memory_space_id: &str,
        _mounted_subject_id: &str,
        _owner_ref: &GovernedMemoryOwnerRef,
        _as_of_time: u64,
        _max_retained_revisions_per_owner: usize,
        _max_distinct_owners: usize,
    ) -> Result<Option<LongTermMemoryVersionReadProjection>> {
        Err(Error::config_code(
            "governed_historical_recall",
            "unsupported_plane_on_esp",
        ))
    }

    pub(crate) fn materialize_runtime_skill_premise_evidence(
        &mut self,
        _memory_space_id: &str,
        _mounted_subject_id: &str,
        _viewer_incarnation: u64,
        max_evidence_reads_per_owner: usize,
    ) -> Result<()> {
        if max_evidence_reads_per_owner == 0 {
            return Err(Error::config_code(
                "recall_runtime_skill_premise_evidence",
                "invalid_budget",
            ));
        }
        Ok(())
    }
}

impl RecallReadView {
    pub(crate) fn historical_long_term_authorities(
        &self,
        _as_of_time: u64,
        _max_retained_revisions_per_owner: usize,
        _max_lineage_depth: usize,
        _max_as_of_candidates: usize,
    ) -> Result<BTreeMap<GovernedMemoryOwnerRef, Box<LongTermHistoricalRecallAuthority>>> {
        Err(Error::config_code(
            "governed_historical_recall",
            "unsupported_plane_on_esp",
        ))
    }
}
