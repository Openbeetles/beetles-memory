#![cfg_attr(feature = "target-esp", allow(dead_code))]
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreMutationBatch {
    pub transaction_id: String,
    pub operation: String,
    pub scope: StoreEventScope,
    pub mutations: Vec<StoreMutation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoreJsonPrecondition {
    Absent {
        namespace: String,
        key: String,
    },
    Exact {
        namespace: String,
        key: String,
        value: Value,
    },
    /// Combined with exact reads, fences insertions into a governed range.
    PrefixCount {
        namespace: String,
        prefix: String,
        count: usize,
    },
}

impl StoreJsonPrecondition {
    pub(crate) fn address(&self) -> (&str, &str) {
        match self {
            Self::Absent { namespace, key } | Self::Exact { namespace, key, .. } => {
                (namespace, key)
            }
            Self::PrefixCount {
                namespace, prefix, ..
            } => (namespace, prefix),
        }
    }

    pub(crate) fn exact_address(&self) -> Option<(&str, &str)> {
        self.document_read().map(|(address, _)| address)
    }

    pub(crate) fn document_read(&self) -> Option<((&str, &str), Option<&Value>)> {
        match self {
            Self::Exact {
                namespace,
                key,
                value,
            } => Some(((namespace, key), Some(value))),
            Self::Absent { namespace, key } => Some(((namespace, key), None)),
            Self::PrefixCount { .. } => None,
        }
    }

    fn target_key(&self) -> (&str, &str, bool) {
        let (namespace, key) = self.address();
        (namespace, key, matches!(self, Self::PrefixCount { .. }))
    }

    pub(crate) fn same_target(&self, other: &Self) -> bool {
        self.target_key() == other.target_key()
    }

    pub(crate) fn merge(
        target: &mut Vec<Self>,
        incoming: impl IntoIterator<Item = Self>,
        conflict: impl FnOnce(&str, &str) -> bm_core::Error,
    ) -> bm_core::Result<()> {
        target.extend(incoming);
        target.sort_unstable_by(|a, b| a.target_key().cmp(&b.target_key()));
        if let Some(pair) = target
            .windows(2)
            .find(|pair| pair[0].same_target(&pair[1]) && pair[0] != pair[1])
        {
            let (namespace, key) = pair[0].address();
            return Err(conflict(namespace, key));
        }
        target.dedup();
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoreBlobPrecondition {
    Absent {
        namespace: String,
        key: String,
    },
    ExactDigest {
        namespace: String,
        key: String,
        content_digest: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoreMutation {
    PutJson {
        namespace: String,
        key: String,
        value: Value,
        event_kind: MemoryStoreEventKind,
        plane: String,
        record_key: String,
    },
    DeleteJson {
        namespace: String,
        key: String,
        event_kind: MemoryStoreEventKind,
        plane: String,
        record_key: String,
    },
    PutBlob {
        namespace: String,
        key: String,
        value: Vec<u8>,
        event_kind: MemoryStoreEventKind,
        plane: String,
        record_key: String,
    },
    DeleteBlob {
        namespace: String,
        key: String,
        event_kind: MemoryStoreEventKind,
        plane: String,
        record_key: String,
    },
    AppendEvent {
        event: Box<MemoryStoreEvent>,
    },
}

impl StoreMutation {
    pub fn put_json(
        namespace: impl Into<String>,
        key: impl Into<String>,
        value: Value,
        event_kind: MemoryStoreEventKind,
    ) -> Self {
        let namespace = namespace.into();
        let key = key.into();
        Self::PutJson {
            plane: namespace.clone(),
            record_key: key.clone(),
            namespace,
            key,
            value,
            event_kind,
        }
    }

    pub fn delete_json(
        namespace: impl Into<String>,
        key: impl Into<String>,
        event_kind: MemoryStoreEventKind,
    ) -> Self {
        let namespace = namespace.into();
        let key = key.into();
        Self::DeleteJson {
            plane: namespace.clone(),
            record_key: key.clone(),
            namespace,
            key,
            event_kind,
        }
    }

    pub fn put_blob(
        namespace: impl Into<String>,
        key: impl Into<String>,
        value: Vec<u8>,
        event_kind: MemoryStoreEventKind,
    ) -> Self {
        let namespace = namespace.into();
        let key = key.into();
        Self::PutBlob {
            plane: namespace.clone(),
            record_key: key.clone(),
            namespace,
            key,
            value,
            event_kind,
        }
    }

    pub fn delete_blob(
        namespace: impl Into<String>,
        key: impl Into<String>,
        event_kind: MemoryStoreEventKind,
    ) -> Self {
        let namespace = namespace.into();
        let key = key.into();
        Self::DeleteBlob {
            plane: namespace.clone(),
            record_key: key.clone(),
            namespace,
            key,
            event_kind,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreMutationBudgetReport {
    pub admission_report_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sqlite: Option<SqliteMutationCapacity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_memory: Option<InMemoryMutationCapacity>,
    pub required_events: usize,
    pub remaining_events: usize,
    pub required_kv_entries: usize,
    pub remaining_kv_entries: usize,
    pub required_blob_bytes: usize,
    pub remaining_blob_bytes: usize,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct InMemoryMutationCapacity {
    /// 提交前后 Store 持有的堆分配上界，包含索引、容器及其分配余量。
    pub resident_bytes_before: u64,
    pub resident_bytes_after: u64,
    /// 写锁内本事务预留的附加峰值，包括物化、验证和增长中的索引或事件数组。
    pub staging_peak_bytes: u64,
    /// 当前 RAM 观测扣除安全水位及采样后已提交的增长上界。
    pub available_additional_bytes: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SqliteMutationCapacity {
    /// 扣除安全水位和采样后主库增长，本笔事务可用的字节数。
    pub available_growth_bytes: u64,
    /// 从事务开始到提交完成，主库回滚日志实际占用的最大逻辑字节数。
    pub rollback_journal_peak_bytes: u64,
    /// 当前数据库所在卷的分配单元。
    pub allocation_unit_bytes: u64,
    /// 主库新增空间与回滚日志分别按分配单元取整后，事务内最大的合计增长。
    pub peak_allocated_growth_bytes: u64,
    /// 执行完 SQL 到 COMMIT 前观测到的主库页数净增量，按页长折算，只在提交成功时返回。
    pub main_growth_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreMutationBatchReport {
    pub transaction_id: String,
    pub admitted: bool,
    pub committed: bool,
    pub mutations: usize,
    pub events: usize,
    pub changed_json: usize,
    pub changed_blobs: usize,
    #[serde(skip)]
    pub(crate) learning_work_enqueued: bool,
    pub budget_report: StoreMutationBudgetReport,
    pub event_ids: Vec<String>,
}
