//! Check the stored byte length before SQLite copies a selected cell into Rust.
use super::*;

/// One governed graph and its outstanding exact addresses share the same
/// offline operation's row and serialized-byte budget.
pub(super) struct VerificationImage<'a> {
    db: &'a Connection,
    pub(super) state: BackendTransactionState,
    pub(super) bytes_left: usize,
    rows_left: usize,
}

pub(super) fn proof_reader(
    db: &Connection,
    mut rows: usize,
    mut bytes: usize,
) -> impl FnMut(&str, &str) -> Result<Option<Value>> + '_ {
    move |ns, key| {
        rows = rows.checked_sub(1).ok_or_else(VerificationImage::full)?;
        let room = bytes
            .checked_sub(ns.len() + key.len())
            .ok_or_else(VerificationImage::full)?;
        if let Some((len, value)) = json_with_size(
            db,
            ns,
            key,
            room,
            "sqlite_store_verify",
            VerificationImage::full,
        )? {
            bytes = room - len;
            Ok(Some(value))
        } else {
            Ok(None)
        }
    }
}

impl<'a> VerificationImage<'a> {
    pub(super) fn external_proof_reader(
        &self,
    ) -> impl FnMut(&str, &str) -> Result<Option<Value>> + '_ {
        proof_reader(self.db, self.rows_left, self.bytes_left)
    }
    pub(super) fn new(db: &'a Connection, capacity: StoreCapacityBudget) -> Self {
        Self {
            db,
            state: BackendTransactionState::default(),
            bytes_left: capacity.snapshot_max_bytes,
            rows_left: capacity.kv_max_entries,
        }
    }

    pub(super) fn full() -> Error {
        Error::config_code(
            super::verify_stream::UNVERIFIED_DOMAIN,
            "graph_exceeds_working_set",
        )
    }

    pub(super) fn read(&mut self, address: (String, String)) -> Result<()> {
        if self.state.json.contains_key(&address) {
            return Ok(());
        }
        let available = self
            .bytes_left
            .checked_sub(address.0.len() + address.1.len())
            .ok_or_else(Self::full)?;
        if let Some((size, value)) = json_with_size(
            self.db,
            &address.0,
            &address.1,
            available,
            "sqlite_store_verify",
            Self::full,
        )? {
            self.rows_left = self.rows_left.checked_sub(1).ok_or_else(Self::full)?;
            self.bytes_left = available - size;
            self.state.json.insert(address, value);
        }
        Ok(())
    }

    pub(super) fn follow(
        &mut self,
        mut addresses: impl FnMut(&str, &Value) -> Result<Vec<(String, String)>>,
    ) -> Result<()> {
        let mut pending = BTreeSet::new();
        for ((ns, _), value) in &self.state.json {
            for address in addresses(ns, value)? {
                if self.state.json.contains_key(&address) || pending.contains(&address) {
                    continue;
                }
                self.bytes_left = self
                    .bytes_left
                    .checked_sub(address.0.len() + address.1.len())
                    .ok_or_else(Self::full)?;
                self.rows_left = self.rows_left.checked_sub(1).ok_or_else(Self::full)?;
                pending.insert(address);
            }
        }
        while let Some(address) = pending.pop_first() {
            self.bytes_left += address.0.len() + address.1.len();
            self.rows_left += 1;
            self.read(address)?;
        }
        Ok(())
    }
}

const JSON: &str = "SELECT CASE WHEN octet_length(value_json)<=?3 THEN value_json END
    FROM bm_kv WHERE namespace=?1 AND key=?2";
const BLOB: &str = "SELECT CASE WHEN octet_length(value_blob)<=?3 THEN value_blob END
    FROM bm_blob WHERE namespace=?1 AND key=?2";

fn read_limit() -> Error {
    Error::config_code(
        "store_consistent_read_budget_exceeded",
        "sqlite_cell_exceeds_remaining_read_budget",
    )
}

pub(super) fn json_raw(
    db: &Connection,
    ns: &str,
    key: &str,
    max: usize,
    stage: &'static str,
) -> Result<Option<String>> {
    load(db, JSON, ns, key, max, stage, read_limit)
}

pub(super) fn json(
    db: &Connection,
    ns: &str,
    key: &str,
    max: usize,
    stage: &'static str,
) -> Result<Option<Value>> {
    Ok(json_with_size(db, ns, key, max, stage, read_limit)?.map(|(_, value)| value))
}

pub(super) fn json_with_size(
    db: &Connection,
    ns: &str,
    key: &str,
    max: usize,
    stage: &'static str,
    exhausted: fn() -> Error,
) -> Result<Option<(usize, Value)>> {
    let raw: Option<String> = load(db, JSON, ns, key, max, stage, exhausted)?;
    raw.map(|text| {
        let value = bm_core::compact_runtime::json::from_str(&text)
            .map_err(|e| Error::config(stage, e.to_string()))?;
        Ok((text.len(), value))
    })
    .transpose()
}

pub(super) fn blob(
    db: &Connection,
    ns: &str,
    key: &str,
    max: usize,
    stage: &'static str,
) -> Result<Option<Vec<u8>>> {
    blob_with_limit(db, ns, key, max, stage, read_limit)
}

pub(super) fn blob_with_limit(
    db: &Connection,
    ns: &str,
    key: &str,
    max: usize,
    stage: &'static str,
    exhausted: fn() -> Error,
) -> Result<Option<Vec<u8>>> {
    load(db, BLOB, ns, key, max, stage, exhausted)
}

fn load<T: rusqlite::types::FromSql>(
    db: &Connection,
    sql: &'static str,
    ns: &str,
    key: &str,
    max: usize,
    stage: &'static str,
    exhausted: fn() -> Error,
) -> Result<Option<T>> {
    let mut query = db
        .prepare_cached(sql)
        .map_err(|e| map_transaction_error(stage, e))?;
    let record = query
        .query_row(
            params![ns, key, i64::try_from(max).unwrap_or(i64::MAX)],
            |r| r.get::<_, Option<T>>(0),
        )
        .optional()
        .map_err(|e| map_transaction_error(stage, e))?;
    match record {
        Some(None) => Err(exhausted()),
        Some(value) => Ok(value),
        None => Ok(None),
    }
}
