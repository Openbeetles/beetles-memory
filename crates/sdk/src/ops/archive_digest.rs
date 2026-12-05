//! Canonical archive JSON is hashed as it is encoded. Object keys are always
//! sorted, including when another workspace consumer enables preserve_order.
use bm_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{self, Write};

#[derive(Default)]
struct EntryDigest {
    hash: Sha256,
    bytes: usize,
}

impl Write for EntryDigest {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(input.len())
            .ok_or_else(|| io::Error::other("archive entry length overflow"))?;
        self.hash.update(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn archive_json_digest(value: &Value) -> Result<(usize, String)> {
    let mut digest = EntryDigest::default();
    canonical_json(value, &mut digest)
        .map_err(|error| Error::io("governed_scope_archive_json", error))?;
    Ok((digest.bytes, format!("{:x}", digest.hash.finalize())))
}

fn canonical_json(value: &Value, output: &mut impl Write) -> io::Result<()> {
    match value {
        Value::Array(items) => {
            output.write_all(b"[")?;
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    output.write_all(b",")?;
                }
                canonical_json(item, output)?;
            }
            output.write_all(b"]")
        }
        Value::Object(fields) => {
            output.write_all(b"{")?;
            let mut keys = fields.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            for (index, key) in keys.into_iter().enumerate() {
                if index != 0 {
                    output.write_all(b",")?;
                }
                serde_json::to_writer(&mut *output, key)?;
                output.write_all(b":")?;
                canonical_json(&fields[key], output)?;
            }
            output.write_all(b"}")
        }
        _ => Ok(serde_json::to_writer(output, value)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_archive_json_has_a_fixed_utf8_byte_digest() {
        let value = serde_json::json!({"q":"line\n\"", "b":-12,"a":[null,true,{"z":"蓝鲸"}]});
        assert_eq!(
            archive_json_digest(&value).unwrap(),
            (
                55,
                "554a1cf9d40e18af666bce6235fc1f1ed5d18ce3f99651aba448ab0561f12449".to_owned()
            )
        );
    }
}
