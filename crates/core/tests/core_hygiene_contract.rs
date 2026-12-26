use std::fs;
use std::path::{Path, PathBuf};

fn core_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).expect("read directory");
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn core_lib_does_not_suppress_dead_code_or_unused_imports_globally() {
    let lib_rs = fs::read_to_string(core_root().join("src/lib.rs")).expect("read lib.rs");
    let compact: String = lib_rs
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    let forbidden_lints = ["dead_code", "unused_imports", "unused", "warnings"];

    let mut rest = compact.as_str();
    while let Some(start) = rest.find("#![allow(") {
        let after = &rest[start + "#![allow(".len()..];
        let end = after.find(")]").expect("closed #![allow(...)] attribute");
        for item in after[..end].split(',') {
            let item = item.trim();
            assert!(
                !forbidden_lints.contains(&item),
                "crates/core/src/lib.rs must not globally allow `{item}`"
            );
        }
        rest = &after[end + 2..];
    }
}

#[test]
fn core_src_has_no_beetle_qq_or_wdt_residue() {
    let src_dir = core_root().join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(!files.is_empty());

    let forbidden = [
        "\"qq\"",
        "\"rel:qq",
        ":qq:",
        "\"qq:",
        "r#\"qq",
        "office.account.qq",
        "feed_current_task",
        "task_wdt",
        "taskwdtthreadpolicy",
    ];
    for file in files {
        let content = fs::read_to_string(&file)
            .expect("read source file")
            .to_ascii_lowercase();
        for needle in forbidden {
            assert!(
                !content.contains(needle),
                "forbidden residue `{needle}` found in {}",
                file.display()
            );
        }
    }
}

#[test]
fn retired_core_files_stay_absent() {
    let root = core_root();
    for rel in [
        "src/skills/capability_atoms.rs",
        "src/state.rs",
        "src/memory/next_gen_contract.rs",
        "src/memory/next_gen_contract",
    ] {
        assert!(!root.join(rel).exists(), "retired path returned: {rel}");
    }
}

#[test]
fn split_domain_modules_stay_within_800_lines() {
    let memory = core_root().join("src/memory");
    let mut files = vec![
        memory.join("subject_projection_report.rs"),
        memory.join("workbench_contract.rs"),
    ];
    collect_rs_files(&memory.join("temporal_graph"), &mut files);
    assert!(files.len() >= 12);

    for file in files {
        let line_count = fs::read_to_string(&file)
            .expect("read split module")
            .lines()
            .count();
        assert!(
            line_count <= 800,
            "{} has {line_count} lines (limit 800)",
            file.display()
        );
    }
}
