use super::*;

#[test]
fn legacy_schema_is_rejected_by_read_only_preflight_without_byte_changes() {
    let path = std::env::temp_dir().join(format!(
        "bm-sqlite-v5-zero-mutation-{}-{}.db",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    let profile = crate::ProfileId::native_dev_full().expect("native test profile");
    let config = StoreBackendConfig::sqlite(&path, profile).expect("sqlite config");
    let mut legacy = StoreSchemaManifest::new(config.backend, config.profile, 7);
    legacy.schema_id = "beetle_memory_store_schema_v5".to_string();
    legacy.schema_version = 5;
    {
        let connection = Connection::open(&path).expect("create legacy sqlite");
        connection
            .execute_batch(
                "CREATE TABLE bm_schema (
                    schema_id TEXT PRIMARY KEY,
                    schema_version INTEGER NOT NULL,
                    manifest_json TEXT NOT NULL
                );",
            )
            .expect("create schema table");
        connection
            .execute(
                "INSERT INTO bm_schema(schema_id, schema_version, manifest_json)
                 VALUES (?1, ?2, ?3)",
                params![
                    &legacy.schema_id,
                    legacy.schema_version,
                    serde_json::to_string(&legacy).expect("legacy manifest")
                ],
            )
            .expect("insert legacy schema");
    }
    let before = std::fs::read(&path).expect("read sqlite before");

    let error =
        validate_existing_sqlite_schema_read_only(&path, &config).expect_err("v5 must fail closed");
    assert_eq!(error.stage(), "store_rebuild_required");
    assert_eq!(std::fs::read(&path).expect("read sqlite after"), before);

    std::fs::remove_file(path).expect("remove sqlite fixture");
}
