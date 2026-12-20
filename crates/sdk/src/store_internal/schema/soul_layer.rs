//! A generation layer has a logical lookup key (sometimes a private path)
//! and a storage address. Only the address belongs in a manifest or index.
//! Binding the opaque locator to the owner also lets the store reject a
//! transplanted envelope for layers whose body omits its original key.
use super::{canonical_scoped_store_key, subject_soul_scope_key};
use bm_core::memory::{SubjectSoulOwnedDocumentV1, SubjectSoulOwnerV1};
use bm_core::{Error, Result};

fn address(space: &str, subject: &str, soul: &str, ns: &str, locator: &str) -> Result<String> {
    let scope =
        canonical_scoped_store_key("subject-soul-layer", &[space, subject, soul, ns, locator])?;
    Ok(format!("{scope}:{locator}"))
}

pub(crate) fn key(owner: &SubjectSoulOwnerV1, ns: &str, logical: &str) -> Result<String> {
    let opaque = canonical_scoped_store_key(
        "subject-soul-locator",
        &[
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            ns,
            logical,
        ],
    )?;
    let (_, locator) = opaque.rsplit_once(':').ok_or_else(invalid)?;
    address(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        ns,
        locator,
    )
}

fn invalid() -> Error {
    Error::config_code("subject_soul_layer", "owner_or_logical_address_mismatch")
}

pub(crate) fn validate(doc: &SubjectSoulOwnedDocumentV1) -> Result<()> {
    let space = &doc.memory_space_id;
    let subject = &doc.subject_id;
    let soul = &doc.soul_id;
    let ns = &doc.namespace;
    let expected = match ns.as_str() {
        "self_authored_core" | "core_revision_ledger" => {
            subject_soul_scope_key(space, subject, soul)?
        }
        "private_garden" | "soul_turn_persona_evidence" => {
            let field = if ns == "private_garden" {
                "path"
            } else {
                "evidence_id"
            };
            let logical = doc
                .body
                .get(field)
                .and_then(|v| v.as_str())
                .ok_or_else(invalid)?;
            if ns == "private_garden"
                && bm_core::memory::normalize_private_garden_doc_path(logical)? != logical
            {
                return Err(invalid());
            }
            key(
                &SubjectSoulOwnerV1 {
                    memory_space_id: space.clone(),
                    subject_id: subject.clone(),
                    soul_id: soul.clone(),
                },
                ns,
                logical,
            )?
        }
        _ => {
            let (_, locator) = doc.physical_key.rsplit_once(':').ok_or_else(invalid)?;
            if locator.len() != 64
                || !locator
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err(invalid());
            }
            address(space, subject, soul, ns, locator)?
        }
    };
    if expected != doc.physical_key {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bm_core::memory::SubjectSoulManifestAddressV1;
    #[test]
    fn soul_layer_same_path_or_relation_is_private_to_one_exact_owner() {
        let owner = |space: &str, subject: &str, soul: &str| SubjectSoulOwnerV1 {
            memory_space_id: space.into(),
            subject_id: subject.into(),
            soul_id: soul.into(),
        };
        let first = owner("S", "a", "soul:first");
        for (ns, id) in [
            ("private_garden", "journal/same.md"),
            ("outer_voice", "relation:1"),
            ("inner_life", "a"),
        ] {
            let physical = key(&first, ns, id).unwrap();
            let address = SubjectSoulManifestAddressV1 {
                namespace: ns.into(),
                physical_key: physical.clone(),
            };
            let doc = |owner: &SubjectSoulOwnerV1, path: &str| {
                SubjectSoulOwnedDocumentV1::new(
                    owner,
                    1,
                    None,
                    &address,
                    &serde_json::json!({"path":path}),
                )
                .unwrap()
            };
            validate(&doc(&first, id)).unwrap();
            if ns == "private_garden" {
                assert!(!physical.contains(id));
                assert!(validate(&doc(&first, "journal/other.md")).is_err());
            }
            for other in [
                owner("T", "a", "soul:first"),
                owner("S", "a::b", "soul:first"),
                owner("S", "a", "soul:second"),
            ] {
                assert_ne!(key(&other, ns, id).unwrap(), physical);
                assert!(validate(&doc(&other, id)).is_err());
            }
        }
    }
}
