use super::*;
use bm_core::memory::MemoryMutationBusinessResult::Erasure;

pub(super) fn bind_result(
    operation: StoreMutationOperationPlan,
    result: &SubjectSoulDurableOperationResultV1,
    batch: &StoreMutationBatch,
) -> std::result::Result<StoreMutationOperationPlan, SubjectSoulStoreFailure> {
    let Some(Erasure {
        planes,
        erased,
        remaining,
        soul_result_digest: None,
    }) = operation.business_result()
    else {
        return Err(SubjectSoulStoreFailure::repair("missing retirement result"));
    };
    if batch.operation != "subject_erasure" || !planes.soul || erased.souls != 1
        || result.committed_report.state_after != SubjectSoulLifecycleStateV1::Deleted
        || operation.identity().mounted_incarnation() == 0
        || !batch.mutations.iter().any(|m| matches!(m, StoreMutation::PutJson {namespace,..} if namespace == SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE))
    {
        return Err(SubjectSoulStoreFailure::repair("invalid terminal retirement plan"));
    }
    let result = Erasure {
        planes: *planes,
        erased: *erased,
        remaining: *remaining,
        soul_result_digest: Some(format!("sha256:{}", result.content_digest)),
    };
    Ok(operation.with_business_result(result))
}

impl SubjectSoulStoreMutationPlan {
    pub(crate) fn new_retirement(
        core: &str,
        expected: SubjectSoulExpectedStateV1,
        post: SubjectSoulStorePostImage,
        mut batch: StoreMutationBatch,
        mut preconditions: Vec<StoreJsonPrecondition>,
        operation: StoreMutationOperationPlan,
        additional: crate::store_internal::StoreOwnerMutationPlan,
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        let (changes, checks, blobs) = additional.into_parts();
        let full = Self::additional_owner_digest(core, &changes, &checks, &blobs)?;
        batch.mutations.extend(changes);
        preconditions.extend(checks);
        let mut plan = Self::new(core, &full, expected, post, batch, preconditions, operation)?;
        plan.blob_preconditions = blobs;
        plan.composite_binding_verified = true;
        Ok(plan)
    }
}
