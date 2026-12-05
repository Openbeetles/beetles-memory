use bm_sdk::nonproduction_replay_harness::{
    MemoryStoreEventKind, StoreEventScope, StoreMutation, StoreMutationBatch, StorePlatform,
};
use bm_sdk::{ProfileId, StoreBackendConfig};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// This integration target has a single test and its own process. Count the
// allocator's requested live bytes, including the temporary old/new overlap
// of a moving realloc. libtest startup has completed before the baseline.
struct CountingAllocator;
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            PEAK.fetch_max(
                LIVE.fetch_add(layout.size(), Relaxed) + layout.size(),
                Relaxed,
            );
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn governed_blob(key: &str, size: usize) -> StoreMutationBatch {
    StoreMutationBatch {
        transaction_id: format!("allocation-{key}"),
        operation: "memory.write".into(),
        scope: StoreEventScope::system("allocation-check"),
        mutations: vec![StoreMutation::PutBlob {
            namespace: "state_fs".into(),
            key: key.into(),
            value: vec![7; size],
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "state_fs".into(),
            record_key: key.into(),
        }],
    }
}

#[test]
fn mixed_store_resident_and_small_and_large_write_peaks_cover_actual_allocations() {
    let profile = ProfileId::native_dev_full().expect("native dev-full profile");
    let store = StorePlatform::open(StoreBackendConfig::in_memory(profile).unwrap()).unwrap();
    let initial = LIVE.load(Relaxed);
    for index in 0..4096 {
        store
            .tamper_json_document_for_nonproduction_harness(
                "allocation-measurement",
                &format!("k{index:04}"),
                json!({"v":1}),
            )
            .unwrap();
    }
    for index in 0..32 {
        store
            .tamper_json_document_for_nonproduction_harness(
                "allocation-measurement",
                &format!("large{index:02}"),
                json!({"body":"x".repeat(65_536)}),
            )
            .unwrap();
    }
    let measured_resident = LIVE.load(Relaxed) - initial;
    assert!(measured_resident > 2 * 1024 * 1024);
    let mut resident_bound = 0;
    for (key, size) in [("small", 1), ("large", 65_536)] {
        let batch = governed_blob(key, size);
        let before = LIVE.load(Relaxed);
        PEAK.store(before, Relaxed);
        let report = store.commit_governed_memory_transaction(batch).unwrap();
        let actual_peak = PEAK.load(Relaxed).saturating_sub(before);
        let charge = report.budget_report.in_memory.unwrap();
        resident_bound = charge.resident_bytes_after;
        assert!(charge.resident_bytes_before >= measured_resident as u64);
        assert!(
            charge.staging_peak_bytes >= actual_peak as u64,
            "{key}: charged {}, allocated {actual_peak}",
            charge.staging_peak_bytes
        );
        eprintln!(
            "{key}: resident {measured_resident} <= {}, extra peak {actual_peak} <= {}",
            charge.resident_bytes_before, charge.staging_peak_bytes
        );
    }
    // Exercise leaf, split and sparse internal JSON nodes independently of the
    // existing 4,128 records. This also catches a future B-tree layout change.
    let nested_baseline = LIVE.load(Relaxed);
    for fields in [0, 1, 5, 10, 11, 12, 31, 63, 127] {
        let mut object = serde_json::Map::new();
        for field in 0..2 * fields {
            object.insert(format!("field-{field:03}"), json!([{"a":1,"b":2,"c":3}]));
        }
        for field in (0..2 * fields).step_by(2) {
            object.remove(&format!("field-{field:03}"));
        }
        store
            .tamper_json_document_for_nonproduction_harness(
                "allocation-measurement",
                &format!("nested-{fields}"),
                serde_json::Value::Object(object),
            )
            .unwrap();
    }
    let nested_live = LIVE.load(Relaxed) - nested_baseline;
    let next = store
        .commit_governed_memory_transaction(governed_blob("nested-check", 1))
        .unwrap()
        .budget_report
        .in_memory
        .unwrap();
    let nested_bound = next.resident_bytes_before - resident_bound;
    assert!(
        nested_bound >= nested_live as u64,
        "nested trees: charged {nested_bound}, allocated {nested_live}"
    );
    eprintln!("nested trees: resident {nested_live} <= {nested_bound}");
}
