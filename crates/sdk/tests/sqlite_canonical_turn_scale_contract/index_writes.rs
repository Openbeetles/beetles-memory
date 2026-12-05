use super::*;
use std::collections::BTreeMap;

// Only this fixture database has these triggers. Its normal SDK connection executes them
// atomically with each statement, including the native term index's own insert/delete triggers.
fn start_observer(db: &Connection) {
    db.execute_batch(
        "CREATE TABLE observed_writes(relation TEXT, operation TEXT, old_ns TEXT, new_ns TEXT);",
    )
    .unwrap();
    for (table, scope) in [("bm_kv_rows", "namespace"), ("bm_transcript_terms", "")] {
        for (action, old, new) in [
            ("INSERT", false, true),
            ("UPDATE", true, true),
            ("DELETE", true, false),
        ] {
            let field = |present, prefix| {
                if present && !scope.is_empty() {
                    format!("{prefix}.{scope}")
                } else {
                    "''".into()
                }
            };
            let sql = format!("CREATE TRIGGER observe_{table}_{action} AFTER {action} ON {table} BEGIN INSERT INTO observed_writes VALUES('{table}','{action}',{},{}); END;",field(old,"OLD"),field(new,"NEW"));
            db.execute_batch(&sql).unwrap();
        }
    }
}

type Changes = BTreeMap<(String, String, String, String), i64>;

fn observe_turn(
    db: &Connection,
    runtime: &MemoryRuntime,
    conversation: &str,
    ordinal: usize,
) -> (Changes, String) {
    db.execute("DELETE FROM observed_writes", []).unwrap();
    let mut input = turn(runtime, conversation, ordinal);
    input.input_messages[0].content = "cobalt orchard".into();
    input.assistant_messages[0].message.content = "indigo valley".into();
    let result = finalize(runtime, input);
    assert!(result.transcript_commit.unwrap().committed);
    let mut query = db.prepare("SELECT relation,operation,old_ns,new_ns,count(*) FROM observed_writes GROUP BY relation,operation,old_ns,new_ns").unwrap();
    let changes = query
        .query_map([], |row| {
            Ok((
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?),
                row.get(4)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Changes>>()
        .unwrap();
    (changes, result.memory_consolidation.job_id.unwrap())
}

#[test]
fn production_single_turn_index_writes_do_not_grow_with_prior_conversations() {
    let fixture = Fixture::create();
    let path = fixture.db();
    let runtime = Arc::new(open(&path, None));
    install_workload_binding(&runtime);
    let engine = MemoryLearningEngine::attach(Arc::clone(&runtime)).unwrap();
    let db = Connection::open(&path).unwrap();
    let seed = finalize(&runtime, turn(&runtime, "seed-source", 0));
    complete(
        &engine,
        seed.memory_consolidation.job_id.as_deref().unwrap(),
    );
    start_observer(&db);
    let (first, job) = observe_turn(&db, &runtime, "first-probe", 1);
    complete(&engine, &job);
    let (next, job) = observe_turn(&db, &runtime, "next-probe", 2);
    complete(&engine, &job);
    let selected = |rows: Changes| {
        rows.into_iter()
            .filter(|((table, _, old, new), _)| {
                table == "bm_transcript_terms"
                    || [old.as_str(), new.as_str()].iter().any(|ns| {
                        ns.starts_with("conversation_")
                            || ns.starts_with("archive_recall")
                            || *ns == "session"
                    })
            })
            .collect::<Changes>()
    };
    let (first, next) = (selected(first), selected(next));
    assert_eq!(
        first, next,
        "an unrelated history changed the number of physical index writes"
    );
    let writes = |relation: &str, op: &str, ns: &str| {
        next.iter()
            .filter(|((table, action, _, after), _)| {
                table == relation && action == op && after == ns
            })
            .map(|(_, count)| *count)
            .sum::<i64>()
    };
    assert_eq!(
        writes("bm_kv_rows", "INSERT", "conversation_catalog_heads"),
        1
    );
    assert_eq!(
        writes("bm_kv_rows", "UPDATE", "conversation_catalog_states"),
        2
    );
    assert_eq!(
        writes("bm_kv_rows", "INSERT", "conversation_message_index"),
        2
    );
    assert!(writes("bm_transcript_terms", "INSERT", "") > 0);
    assert!(next.keys().all(|(_, _, old, new)| !matches!(
        old.as_str(),
        "session" | "archive_recall_manifests"
    ) && !matches!(
        new.as_str(),
        "session" | "archive_recall_manifests"
    )));
}
