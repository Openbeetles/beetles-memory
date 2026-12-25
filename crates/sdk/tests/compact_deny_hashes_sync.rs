#[path = "compact_deny_hashes_sync/lexer.rs"]
mod lexer;
#[path = "compact_deny_hashes_sync/scanner.rs"]
mod scanner;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use lexer::{tokenize, Token};
use scanner::{
    collect_rs_files, scan_source_for_test, scan_workspace_production_types, EnumTagging, ItemKind,
    ScannedType,
};

fn fnv1a_32(name: &str) -> u32 {
    let mut h = 0x811c_9dc5_u32;
    for &b in name.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn hits_esp_scan_struct_object(item: &ScannedType) -> bool {
    if !item.has_deserialize {
        return false;
    }
    match item.kind {
        ItemKind::Struct => item.named_struct,
        ItemKind::Enum => {
            item.enum_tagging == Some(EnumTagging::External) && item.has_struct_variant
        }
    }
}

fn parse_committed_deny_hashes(root: &Path) -> Vec<u32> {
    let path = root.join("crates/core/src/compact_runtime/deny_hashes.rs");
    let text = fs::read_to_string(&path).expect("read deny_hashes.rs");
    let mut hashes = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 10 <= bytes.len() {
        if bytes[i] == b'0'
            && bytes[i + 1] == b'x'
            && bytes[i + 2..i + 10].iter().all(|b| b.is_ascii_hexdigit())
        {
            let hex = &text[i + 2..i + 10];
            hashes.push(u32::from_str_radix(hex, 16).expect("valid u32 hex"));
            i += 10;
            continue;
        }
        i += 1;
    }
    hashes
}

fn format_deny_hashes_rs(sorted_hashes: &[u32]) -> String {
    let mut out = String::new();
    out.push_str(
        "// Auto-generated from crates/core/src and crates/sdk/src production `#[serde(deny_unknown_fields)]` types.\n",
    );
    out.push_str(
        "// Regenerate with: BM_WRITE_COMPACT_DENY_HASHES=1 cargo test --locked -p bm-sdk --test compact_deny_hashes_sync -- --ignored write_compact_deny_hashes_table\n",
    );
    out.push_str(&format!(
        "pub(super) const DENY_UNKNOWN_HASHES: [u32; {}] = [\n",
        sorted_hashes.len()
    ));
    for chunk in sorted_hashes.chunks(8) {
        out.push_str("    ");
        for (idx, h) in chunk.iter().enumerate() {
            if idx > 0 {
                out.push(' ');
            }
            out.push_str(&format!("0x{h:08x},"));
        }
        out.push('\n');
    }
    out.push_str("];\n");
    out
}

fn collect_expected_hashes(items: &[ScannedType]) -> BTreeMap<u32, Vec<String>> {
    let mut by_hash: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
    for item in items {
        if item.has_deny_unknown_fields && hits_esp_scan_struct_object(item) {
            by_hash
                .entry(fnv1a_32(&item.wire_name))
                .or_default()
                .insert(item.wire_name.clone());
        }
    }
    by_hash
        .into_iter()
        .map(|(h, names)| (h, names.into_iter().collect()))
        .collect()
}

#[test]
fn compact_deny_unknown_hashes_are_in_sync() {
    let root = workspace_root();
    let report = scan_workspace_production_types(&root);
    assert!(
        report.unadapted_macros.is_empty(),
        "unadapted macro_rules! with serde deny_unknown_fields/alias found (adapt in scanner.rs): {:?}",
        report.unadapted_macros
    );
    let items = &report.types;
    let expected_map = collect_expected_hashes(items);

    // Invariant 2a: zero intra-target FNV-1a collisions
    let intra_collisions: Vec<String> = expected_map
        .iter()
        .filter(|(_, names)| names.len() > 1)
        .map(|(h, names)| format!("0x{h:08x}: {names:?}"))
        .collect();
    assert!(
        intra_collisions.is_empty(),
        "FNV-1a hash collision among deny_unknown_fields types: {intra_collisions:?}"
    );

    // Invariant 3: zero collisions with non-deny Deserialize types
    let mut cross_collisions = Vec::new();
    for item in items {
        if !item.has_deny_unknown_fields && hits_esp_scan_struct_object(item) {
            let h = fnv1a_32(&item.wire_name);
            if let Some(deny_names) = expected_map.get(&h) {
                cross_collisions.push(format!(
                    "{} ({}) collides with deny type {deny_names:?} at 0x{h:08x}",
                    item.name, item.rel_path
                ));
            }
        }
    }
    assert!(
        cross_collisions.is_empty(),
        "non-deny Deserialize types collide with DENY_UNKNOWN_HASHES: {cross_collisions:?}"
    );

    // Invariant 4: zero #[serde(alias = ...)] across core/src and sdk/src
    let alias_types: Vec<String> = items
        .iter()
        .filter(|it| it.has_serde_alias)
        .map(|it| format!("{} ({})", it.name, it.rel_path))
        .collect();
    assert!(
        alias_types.is_empty(),
        "compact_runtime target-esp does not support #[serde(alias = ...)]: {alias_types:?}"
    );

    // Invariant 5: zero unadapted adjacently-tagged deny_unknown_fields enums
    let adjacent_enums: Vec<String> = items
        .iter()
        .filter(|it| it.has_deny_unknown_fields && it.enum_tagging == Some(EnumTagging::Adjacent))
        .map(|it| format!("{} ({})", it.name, it.rel_path))
        .collect();
    assert!(
        adjacent_enums.is_empty(),
        "unadapted adjacently-tagged deny_unknown_fields enums found: {adjacent_enums:?}"
    );

    // Invariant 6: zero variant-level deny_unknown_fields on non-deny externally-tagged enums
    let variant_deny_enums: Vec<String> = items
        .iter()
        .filter(|it| {
            !it.has_deny_unknown_fields
                && it.enum_tagging == Some(EnumTagging::External)
                && it.has_variant_deny_unknown_fields
        })
        .map(|it| format!("{} ({})", it.name, it.rel_path))
        .collect();
    assert!(
        variant_deny_enums.is_empty(),
        "variant-level deny_unknown_fields on non-deny external enum is unsupported on target-esp: {variant_deny_enums:?}"
    );

    // Invariant 7: self-verifying scan boundary (only core & sdk reference compact_runtime)
    let mut foreign_callers = Vec::new();
    for entry in fs::read_dir(root.join("crates")).expect("read crates/") {
        let entry = entry.expect("crate entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "core" || name == "sdk" {
            continue;
        }
        let src_dir = entry.path().join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut crate_files = Vec::new();
        collect_rs_files(&src_dir, &mut crate_files);
        for file in crate_files {
            let text = fs::read_to_string(&file).expect("read foreign crate rs");
            if tokenize(&text)
                .iter()
                .any(|tok| matches!(tok, Token::Ident(id) if id == "compact_runtime"))
            {
                foreign_callers.push(file.strip_prefix(&root).unwrap().display().to_string());
            }
        }
    }
    assert!(
        foreign_callers.is_empty(),
        "crates outside core/sdk reference compact_runtime and must be added to deny_hashes sync scan: {foreign_callers:?}"
    );

    // Invariant 1 & 2b: committed DENY_UNKNOWN_HASHES is strictly ascending and exact match
    let committed = parse_committed_deny_hashes(&root);
    assert!(
        committed.windows(2).all(|w| w[0] < w[1]),
        "DENY_UNKNOWN_HASHES must be strictly ascending without duplicates"
    );
    let committed_set: BTreeSet<u32> = committed.iter().copied().collect();
    let expected_set: BTreeSet<u32> = expected_map.keys().copied().collect();

    let missing: Vec<String> = expected_set
        .difference(&committed_set)
        .map(|h| format!("0x{h:08x} ({})", expected_map[h][0]))
        .collect();
    let extra: Vec<String> = committed_set
        .difference(&expected_set)
        .map(|h| format!("0x{h:08x}"))
        .collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "DENY_UNKNOWN_HASHES out of sync (expected={}, committed={}, missing={}, extra={}):\nmissing={missing:?}\nextra={extra:?}\nRegenerate with: BM_WRITE_COMPACT_DENY_HASHES=1 cargo test --locked -p bm-sdk --test compact_deny_hashes_sync -- --ignored write_compact_deny_hashes_table",
        expected_set.len(),
        committed_set.len(),
        missing.len(),
        extra.len(),
    );
}

#[test]
#[ignore = "explicit table regeneration via BM_WRITE_COMPACT_DENY_HASHES=1"]
fn write_compact_deny_hashes_table() {
    assert_eq!(
        std::env::var("BM_WRITE_COMPACT_DENY_HASHES").as_deref(),
        Ok("1"),
        "set BM_WRITE_COMPACT_DENY_HASHES=1 to regenerate deny_hashes.rs"
    );
    let root = workspace_root();
    let report = scan_workspace_production_types(&root);
    assert!(
        report.unadapted_macros.is_empty(),
        "unadapted macro_rules! with serde deny_unknown_fields/alias found: {:?}",
        report.unadapted_macros
    );
    let expected_map = collect_expected_hashes(&report.types);
    let sorted: Vec<u32> = expected_map.keys().copied().collect();
    let content = format_deny_hashes_rs(&sorted);
    fs::write(
        root.join("crates/core/src/compact_runtime/deny_hashes.rs"),
        content,
    )
    .expect("write deny_hashes.rs");
}

#[test]
fn scanner_handles_rust_syntax_and_serde_edge_cases() {
    let synthetic = r###"
        const QUOTE: u8 = b'"';
        const SLASH: u8 = b'\\';
        const RAW: &str = r#"struct FakeInRaw { x: u32 }"#;
        let r#struct = 1;

        #[cfg(not(test))]
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct KeptNotTest {
            a: u32,
        }

        #[cfg(any(target_os = "espidf", test))]
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct KeptAnyEspOrTest {
            a: u32,
        }

        #[cfg(all(test, feature = "nonproduction-replay-harness"))]
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct SkippedAllTest {
            a: u32,
        }

        #[test]
        fn top_level_test_fn() {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct SkippedLocalTest {
                a: u32,
            }
        }

        #[cfg_attr(feature = "target-esp", derive(Deserialize))]
        #[cfg_attr(feature = "target-esp", serde(deny_unknown_fields))]
        pub struct CfgAttrDeny {
            a: u32,
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename(deserialize = "CustomWire"))]
        pub struct r#Type {
            a: u32,
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct FnHolder<F: Fn(u32) -> (u32, u32)>
        where
            F: Fn(u32),
        {
            f: F,
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub enum WhereEnum<T>
        where
            T: Fn(u32),
        {
            Variant { x: T },
        }

        macro_rules! unadapted_deny_macro {
            ($n:ident) => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct $n {
                    x: u32,
                }
            };
        }
    "###;

    let report = scan_source_for_test(synthetic);
    let wire_names: BTreeSet<String> = report
        .types
        .iter()
        .filter(|t| t.has_deny_unknown_fields && hits_esp_scan_struct_object(t))
        .map(|t| t.wire_name.clone())
        .collect();
    let expected: BTreeSet<String> = [
        "KeptNotTest",
        "KeptAnyEspOrTest",
        "CfgAttrDeny",
        "CustomWire",
        "FnHolder",
        "WhereEnum",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(wire_names, expected);
    assert_eq!(
        report.unadapted_macros,
        vec!["unadapted_deny_macro (<synthetic>)"]
    );
}

#[cfg(feature = "target-esp")]
#[test]
fn target_esp_rejects_unknown_fields_on_sdk_deny_types() {
    // 1. Externally-tagged SDK struct-variant enum
    let valid_delete = bm_sdk::MemoryEvidenceDocumentMutation::Delete {
        owner: bm_core::memory::GovernedOwnerRevisionRef {
            owner_ref: bm_core::memory::GovernedMemoryOwnerRef {
                owner_plane: bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument,
                owner_id: "doc-1".to_string(),
            },
            owner_revision: 1,
        },
        scope: bm_sdk::EvidenceDocumentScope::default(),
    };
    let mut value = bm_core::compact_runtime::json::to_value(&valid_delete).expect("serialize");
    value["Delete"]
        .as_object_mut()
        .expect("Delete object")
        .insert("__unexpected_extra_field".to_string(), serde_json::json!(1));
    let raw = serde_json::to_string(&value).expect("stringify");
    let err =
        bm_core::compact_runtime::json::from_str::<bm_sdk::MemoryEvidenceDocumentMutation>(&raw)
            .expect_err("externally-tagged struct variant must reject unknown field on target-esp");
    assert!(err.to_string().contains("unknown field"), "{err}");

    // 2. Previously-missed public SDK struct: MemoryEvidenceDocumentListRequest (0xfc38e8ab)
    let list_req = bm_sdk::MemoryEvidenceDocumentListRequest {
        memory_space_id: "space-1".to_string(),
        scope: None,
        collection_id: None,
        logical_document_id: None,
        include_expired: false,
        cursor: None,
        limit: 10,
    };
    let mut list_val = bm_core::compact_runtime::json::to_value(&list_req).expect("serialize");
    list_val
        .as_object_mut()
        .expect("list request object")
        .insert("__unexpected_extra_field".to_string(), serde_json::json!(1));
    let list_err = bm_core::compact_runtime::json::from_str::<
        bm_sdk::MemoryEvidenceDocumentListRequest,
    >(&serde_json::to_string(&list_val).expect("stringify"))
    .expect_err("MemoryEvidenceDocumentListRequest must reject unknown field on target-esp");
    assert!(list_err.to_string().contains("unknown field"), "{list_err}");

    // 3. Previously-missed public SDK/core struct: MemoryGraphListFilter (0x5226eadc)
    let mut filter_val =
        bm_core::compact_runtime::json::to_value(&bm_sdk::MemoryGraphListFilter::default())
            .expect("serialize");
    filter_val
        .as_object_mut()
        .expect("filter object")
        .insert("__unexpected_extra_field".to_string(), serde_json::json!(1));
    let filter_err = bm_core::compact_runtime::json::from_str::<bm_sdk::MemoryGraphListFilter>(
        &serde_json::to_string(&filter_val).expect("stringify"),
    )
    .expect_err("MemoryGraphListFilter must reject unknown field on target-esp");
    assert!(
        filter_err.to_string().contains("unknown field"),
        "{filter_err}"
    );
}
