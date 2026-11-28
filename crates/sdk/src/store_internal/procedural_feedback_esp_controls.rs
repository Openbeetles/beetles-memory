#![allow(dead_code)]
use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{MemoryMutationOperationIdentity, ProceduralSubjectScopeV1};
use bm_core::{Error, Result};

use super::super::schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE;
use super::super::transaction::BackendTransactionState;
use super::super::{StoreCapacityBudget, StoreMutationOperationPlan};
use super::ProceduralMutationAuthorization;
use crate::{StoreJsonPrecondition, StoreMutation, StoreMutationBatch, StorePlatform};

pub(crate) mod source_dependents {
    use super::*;

    pub(crate) enum SourceValidationScope<'a> {
        StoreOpen,
        Transaction(&'a BTreeSet<(String, String)>),
    }

    pub(crate) struct SourceDependencyReadProof {
        empty: BTreeSet<(String, String)>,
    }

    impl SourceDependencyReadProof {
        pub(crate) fn prepare(
            _platform: &StorePlatform,
            _batch: &StoreMutationBatch,
            _conditions: &[StoreJsonPrecondition],
            _capacity: StoreCapacityBudget,
        ) -> Result<Self> {
            Ok(Self {
                empty: BTreeSet::new(),
            })
        }

        pub(crate) fn actual_reads(&self) -> impl Iterator<Item = &(String, String)> {
            self.empty.iter()
        }

        pub(crate) fn admit_node(
            &self,
            _namespace: &str,
            _key: &str,
            _value: &serde_json::Value,
            _scope: Option<&ProceduralSubjectScopeV1>,
            _batch: &StoreMutationBatch,
            _dependencies: &[(String, String)],
        ) -> Result<()> {
            Ok(())
        }
    }

    pub(crate) fn relevant(namespace: &str) -> bool {
        namespace == PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
    }

    pub(crate) fn append(
        _platform: &StorePlatform,
        batch: &mut StoreMutationBatch,
        _preconditions: &mut Vec<StoreJsonPrecondition>,
        _operation: Option<&MemoryMutationOperationIdentity>,
        _now: u64,
        _capacity: StoreCapacityBudget,
    ) -> Result<()> {
        if batch.mutations.iter().any(|m| {
            matches!(
                m,
                StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. }
                if namespace == PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
            )
        }) {
            return Err(Error::config_code(
                "procedural_source_root_authority",
                "unsupported_plane_on_esp",
            ));
        }
        Ok(())
    }

    pub(crate) fn merge_conditions(
        target: &mut Vec<StoreJsonPrecondition>,
        values: impl IntoIterator<Item = StoreJsonPrecondition>,
    ) -> Result<()> {
        super::super::super::merge_json_preconditions(target, values)
    }

    pub(crate) fn validate_image(
        json: &BTreeMap<(String, String), serde_json::Value>,
        _scope: SourceValidationScope<'_>,
    ) -> Result<()> {
        if json
            .keys()
            .any(|(ns, _)| ns == PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE)
        {
            return Err(Error::config_code(
                "procedural_source_closure_repair_required",
                "unsupported_plane_on_esp",
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_transition(
        _before: &BackendTransactionState,
        after: &BackendTransactionState,
        _transaction_id: &str,
        _conditions: &[StoreJsonPrecondition],
    ) -> Result<BTreeSet<String>> {
        validate_image(&after.json, SourceValidationScope::StoreOpen)?;
        Ok(BTreeSet::new())
    }
}

pub(crate) mod runtime_skill_control {
    use super::*;
    pub(crate) fn append(
        _platform: &StorePlatform,
        _batch: &mut StoreMutationBatch,
        _conditions: &mut Vec<StoreJsonPrecondition>,
        _operation: Option<&StoreMutationOperationPlan>,
        _now: u64,
        _capacity: StoreCapacityBudget,
    ) -> Result<()> {
        Ok(())
    }
    pub(crate) fn validate_transition(
        _before: &BackendTransactionState,
        _after: &BackendTransactionState,
        _transaction: &str,
        _conditions: &[StoreJsonPrecondition],
        _authority: Option<&ProceduralMutationAuthorization>,
    ) -> Result<BTreeSet<String>> {
        Ok(BTreeSet::new())
    }
}

pub(crate) mod transcript_control {
    use super::*;
    pub(crate) fn append(
        _platform: &StorePlatform,
        _batch: &mut StoreMutationBatch,
        _conditions: &mut Vec<StoreJsonPrecondition>,
        _operation: Option<&StoreMutationOperationPlan>,
        _now: u64,
        _capacity: StoreCapacityBudget,
    ) -> Result<()> {
        Ok(())
    }
    pub(crate) fn validate_transition(
        _before: &BackendTransactionState,
        _after: &BackendTransactionState,
        _transaction: &str,
        _conditions: &[StoreJsonPrecondition],
    ) -> Result<BTreeSet<String>> {
        Ok(BTreeSet::new())
    }
}
