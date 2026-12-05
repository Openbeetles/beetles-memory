use super::*;

struct ReturnedRows(Vec<StoreBoundedKnownJsonRead>);

impl StoreImmutableReadSession for ReturnedRows {
    fn read_json_known_keys(
        &mut self,
        _: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        Ok(std::mem::take(&mut self.0))
    }

    fn read_blob_known_keys(
        &mut self,
        _: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        panic!("JSON evidence addresses must not read blobs")
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        panic!("a failed evidence read must not issue a receipt")
    }
}

fn absent(namespace: &str, key: &str) -> StoreBoundedKnownJsonRead {
    StoreBoundedKnownJsonRead {
        namespace: namespace.into(),
        key: key.into(),
        value: None,
    }
}

#[test]
fn exact_reader_rejects_missing_extra_reordered_or_wrong_addresses() {
    let requested = [("docs".into(), "a".into()), ("docs".into(), "b".into())];
    let a = absent("docs", "a");
    let b = absent("docs", "b");
    for returned in [
        vec![a.clone()],
        vec![a.clone(), b.clone(), absent("docs", "c")],
        vec![b.clone(), a.clone()],
        vec![a.clone(), absent("other", "b")],
        vec![a.clone(), absent("docs", "c")],
    ] {
        let error =
            read_json_known_keys_exact(&mut ReturnedRows(returned), &requested, "exact_test")
                .unwrap_err();
        assert_eq!(error.stage(), "exact_test");
    }
    let reads = read_json_known_keys_exact(
        &mut ReturnedRows(vec![a.clone(), b.clone()]),
        &requested,
        "exact_test",
    )
    .unwrap();
    assert_eq!(reads, [a, b]);
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn exact_reader_requires_an_explicit_manifest_address_before_issuing_a_receipt() {
    let request = StoreGovernedEvidenceExactReadRequest {
        memory_space_id: "space:test".into(),
        mounted_subject_id: "subject:test".into(),
        owner_keys: vec!["owner:test".into()],
        include_all_manifest_bindings: false,
        allow_missing_manifest_for_empty_scope: false,
    };
    let error = read_governed_evidence_exact_in_session(&mut ReturnedRows(Vec::new()), &request)
        .unwrap_err();
    assert_eq!(error.stage(), "governed_evidence_exact_read");
}
