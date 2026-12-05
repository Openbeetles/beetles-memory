use super::*;

#[test]
fn private_stream_validates_two_authorities_and_rejects_a_missing_source_claim_before_publication()
{
    let fixture = Fixture::create();
    let runtime = open(&fixture.db(), Some(CONVERSATION));
    super::public::save_evidence(&runtime, 1, "The first archived observation is red.");
    super::public::save_evidence(&runtime, 2, "The second archived observation is blue.");
    let scope = scope(&runtime);
    let request = request(&runtime);
    let archive = fixture.root.join("validated.bm");
    let target = fixture.root.join("target.sqlite");
    let exported = runtime
        .export_memory_space_stream(request.clone(), &archive, |_| ControlFlow::Continue(()))
        .unwrap();
    let restored = runtime
        .restore_memory_space_stream_to_new_sqlite(scope, PRIVATE, &archive, &target, |_| {
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(restored, exported);
    let documents = |db: &Path| -> Vec<(String, String)> {
        let conn = read_only(db);
        let mut q=conn.prepare("SELECT key,value_json FROM bm_kv WHERE namespace='governed_evidence_documents' ORDER BY key").unwrap();
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let source = documents(&fixture.db());
    assert_eq!(source.len(), 2);
    assert_eq!(documents(&target), source);
    let db = Connection::open(fixture.db()).unwrap();
    assert_eq!(db.execute("DELETE FROM bm_kv_rows WHERE namespace='governed_evidence_source_refs' AND key=(SELECT max(key) FROM bm_kv WHERE namespace='governed_evidence_source_refs')",[]).unwrap(),1);
    let rejected = fixture.root.join("rejected.bm");
    assert!(runtime
        .export_memory_space_stream(request, &rejected, |_| ControlFlow::Continue(()))
        .is_err());
    assert!(!rejected.exists());
}
