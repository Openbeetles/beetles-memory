#!/usr/bin/env python3
"""Deterministic, sub-second anti-hallucination static gate for Beetle Memory."""
from __future__ import annotations

import os
import re
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
TESTS_DIR = SCRIPT_DIR / "tests"
sys.dont_write_bytecode = True
if str(TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(TESTS_DIR))
REPO_ROOT = SCRIPT_DIR.parent

from rust_lexer_lite import (  # noqa: E402
    blank_cfg_test_items,
    cfg_test_spans,
    strip_cfg_test_items,
    strip_rust_lexical,
)

RUST_SKIP_DIRS: frozenset[str] = frozenset(
    {"target", "tests", "examples", "benches", "node_modules", "dist", ".git"}
)
AGENTS_MD_MAX_BYTES = 22000
STORAGE_MAX_FILE_PROD_LINES = 800
STORAGE_FORBIDDEN_DIRECT_RE = re.compile(r"\bcrate::(?:runtime|learning|ops|store_internal)\b")
STORAGE_FORBIDDEN_GROUP_HEAD_RE = re.compile(r"\bcrate::\{")
STORAGE_FORBIDDEN_MOD_RE = re.compile(r"\b(?:runtime|learning|ops|store_internal)\b")
BEETLE_LEAK_RE = re.compile(
    r"SourceKind::Beetle|adapter-beetle|compat-beetle|migration-beetle|BeetleSkill|BeetleMigration"
)
LEGACY_STORE_RE = re.compile(
    r"\b(?:"
    r"metered_vfs|"
    r"StoreOpenClosureCertificate|"
    r"closure_certificate_digest|"
    r"open_event_id|"
    r"SealedSoulView|"
    r"RejectingContinuitySoulImportStore|"
    r"sealed_soul_store_write_error|"
    r"legacy_governance_queue_reset_required|"
    r"legacy_reset_required|"
    r"retired_bridges|"
    r"legacy_relationship_constitution_error|"
    r"legacy_turn_continuity_evidence_error|"
    r"MemoryMutationAuditRecord|"
    r"MEMORY_MUTATION_AUDIT_NAMESPACE|"
    r"validate_pair_with_audit|"
    r"store_internal|"
    r"bm_store_root|"
    r"bm_kv_rows|"
    r"bm_archive_clock|"
    r"bm_archive_generations|"
    r"bm_snapshot_manifest|"
    r"reclaim_retired_archive_batch"
    r")\b"
)
HOTPATH_UNBOUNDED_SCAN_FILES: tuple[str, ...] = (
    "crates/sdk/src/runtime/soul_store/read_snapshot.rs",
    "crates/sdk/src/runtime/soul_store/pristine_verify.rs",
    "crates/sdk/src/runtime/scoped_adapters/extended_validators.rs",
    "crates/sdk/src/runtime/scoped_adapters/evidence_validators.rs",
    "crates/sdk/src/runtime/scoped_adapters/evidence_post_image.rs",
    "crates/sdk/src/runtime/scoped_adapters/commit_validators.rs",
    "crates/sdk/src/runtime/scoped_adapters/capsule_store.rs",
    "crates/sdk/src/runtime/perception_store/tx_validator.rs",
    "crates/sdk/src/runtime/perception_store/tx_source_state.rs",
    "crates/sdk/src/runtime/perception_store/tx_lineage_and_episodes.rs",
    "crates/sdk/src/runtime/perception_store/episodes.rs",
    "crates/sdk/src/runtime/archive_engine/stream_export.rs",
    "crates/sdk/src/runtime/archive_engine/stream_import.rs",
    "crates/sdk/src/runtime/archive_engine/root_inspect.rs",
    "crates/sdk/src/runtime/archive_engine/scope_ownership.rs",
    "crates/sdk/src/runtime/archive_engine/paged_staging.rs",
    "crates/sdk/src/runtime/archive_engine/target_reconcile.rs",
)
HOTPATH_EMPTY_PREFIX_SCAN_RE = re.compile(r'\blist_json_prefix\s*\([^)]*,\s*""\s*\)')


def _walk_pruned(base_dir: Path, skip_dirs: frozenset[str], suffix: str | None = None) -> list[Path]:
    found: list[Path] = []
    if not base_dir.is_dir():
        return found
    for dirpath, dirnames, filenames in os.walk(base_dir):
        dirnames[:] = sorted(d for d in dirnames if d not in skip_dirs)
        for fname in sorted(filenames):
            if suffix is None or fname.endswith(suffix):
                found.append(Path(dirpath) / fname)
    return found


def _iter_prod_rust_files(root: Path) -> list[Path]:
    files: list[Path] = []
    for base in (root / "crates", root / "apps/desktop/src-tauri/src"):
        for path in _walk_pruned(base, RUST_SKIP_DIRS, ".rs"):
            if path.name == "tests.rs" or path.name.endswith("_tests.rs"):
                continue
            files.append(path)
    return files


def check_workspace_crate_coverage(root: Path) -> list[str]:
    errors: list[str] = []
    cargo_toml = root / "Cargo.toml"
    if not cargo_toml.is_file():
        return [f"[workspace-coverage] missing {cargo_toml}"]

    cargo_text = cargo_toml.read_text(encoding="utf-8")
    ws_match = re.search(r"\[workspace\].*?members\s*=\s*\[(.*?)\]", cargo_text, re.S)
    if not ws_match:
        return ["[workspace-coverage] root Cargo.toml missing [workspace] members list"]
    members = set(re.findall(r'"([^"]+)"', ws_match.group(1)))

    discovered: set[str] = set()
    if (root / "crates").is_dir():
        for manifest in sorted((root / "crates").glob("*/Cargo.toml")):
            discovered.add(manifest.parent.relative_to(root).as_posix())
    desktop_manifest = root / "apps/desktop/src-tauri/Cargo.toml"
    if desktop_manifest.is_file():
        discovered.add("apps/desktop/src-tauri")

    for crate_path in sorted(discovered - members):
        errors.append(f"[workspace-coverage] {crate_path} has Cargo.toml but is missing from [workspace].members")
    for member in sorted(members):
        if not (root / member / "Cargo.toml").is_file():
            errors.append(f"[workspace-coverage] stale workspace member '{member}' has no Cargo.toml")
    return errors


def check_no_prod_placeholders(root: Path) -> list[str]:
    errors: list[str] = []
    stub_re = re.compile(r"\b(todo|unimplemented)\s*!\s*[\(\[\{]")
    for path in _iter_prod_rust_files(root):
        raw = path.read_text(encoding="utf-8", errors="ignore")
        if "todo" not in raw and "unimplemented" not in raw:
            continue
        stripped = strip_rust_lexical(raw, keep_strings=False)
        prod_only = strip_cfg_test_items(stripped)
        rel = path.relative_to(root).as_posix()
        for lineno, line in enumerate(prod_only.splitlines(), 1):
            m = stub_re.search(line)
            if m:
                errors.append(f"[prod-placeholder] {rel}:{lineno} contains {m.group(1)}!() in production code")
    return errors


def check_no_public_dev_docs_leaks(root: Path) -> list[str]:
    errors: list[str] = []
    readme = root / "README.md"
    if readme.is_file():
        for lineno, line in enumerate(readme.read_text(encoding="utf-8", errors="ignore").splitlines(), 1):
            if "dev-docs/" in line:
                errors.append(f"[public-leak] README.md:{lineno} references internal dev-docs/")
    docs_dir = root / "docs"
    for path in _walk_pruned(docs_dir, frozenset({".git", "node_modules"})):
        rel = path.relative_to(root).as_posix()
        for lineno, line in enumerate(path.read_text(encoding="utf-8", errors="ignore").splitlines(), 1):
            if "dev-docs/" in line:
                errors.append(f"[public-leak] {rel}:{lineno} references internal dev-docs/")
    for path in _iter_prod_rust_files(root):
        raw = path.read_text(encoding="utf-8", errors="ignore")
        if "dev-docs/" not in raw:
            continue
        prod_raw = blank_cfg_test_items(raw)
        rel = path.relative_to(root).as_posix()
        for lineno, line in enumerate(prod_raw.splitlines(), 1):
            if "dev-docs/" in line:
                errors.append(f"[public-leak] {rel}:{lineno} references internal dev-docs/ in production Rust")
    return errors


def check_no_zombie_build_scripts(root: Path) -> list[str]:
    errors: list[str] = []
    build_files: list[Path] = []
    if (root / "crates").is_dir():
        build_files.extend(sorted((root / "crates").glob("*/build.rs")))
    desktop_build = root / "apps/desktop/src-tauri/build.rs"
    if desktop_build.is_file():
        build_files.append(desktop_build)

    emit_re = re.compile(r"cargo::?rustc-env=([A-Za-z0-9_]+)=")
    env_re = re.compile(r'\b(?:option_)?env!\s*\(\s*"([A-Za-z0-9_]+)"\s*(?:,|\))')

    for bf in build_files:
        crate_dir = bf.parent
        rel_bf = bf.relative_to(root).as_posix()
        bf_code = strip_rust_lexical(bf.read_text(encoding="utf-8", errors="ignore"), keep_strings=True)
        emitted = sorted(set(emit_re.findall(bf_code)))
        if not emitted:
            continue
        consumed: set[str] = set()
        for rs_file in _walk_pruned(crate_dir, frozenset({"target", ".git"}), ".rs"):
            if rs_file == bf:
                continue
            src_code = strip_rust_lexical(
                rs_file.read_text(encoding="utf-8", errors="ignore"),
                keep_strings=True,
            )
            consumed.update(env_re.findall(src_code))
        for var in emitted:
            if var not in consumed:
                errors.append(
                    f"[zombie-build] {rel_bf} emits rustc-env '{var}' unused in {crate_dir.relative_to(root).as_posix()}"
                )
    return errors


def check_portable_shell_grep(root: Path) -> list[str]:
    errors: list[str] = []
    grep_word_boundary_re = re.compile(r"(^|[;&|(\s])grep\b[^#\n]*\\b")
    shell_files: list[Path] = []
    for folder in (root / "scripts", root / "scripts/tests"):
        if folder.is_dir():
            shell_files.extend(sorted(folder.glob("*.sh")))
    for path in shell_files:
        rel = path.relative_to(root).as_posix()
        for lineno, line in enumerate(path.read_text(encoding="utf-8", errors="ignore").splitlines(), 1):
            stripped = line.lstrip()
            if not stripped or stripped.startswith("#"):
                continue
            if grep_word_boundary_re.search(line):
                errors.append(
                    f"[portable-grep] {rel}:{lineno} uses non-portable GNU \\b with grep (fails silently on macOS BSD grep)"
                )
    return errors


def check_no_beetle_product_leakage(root: Path) -> list[str]:
    errors: list[str] = []
    targets: list[Path] = []
    for top in (root / "Cargo.toml", root / "Cargo.lock"):
        if top.is_file():
            targets.append(top)
    targets.extend(_walk_pruned(root / "crates", frozenset({"target", ".git"})))
    for path in targets:
        rel = path.relative_to(root).as_posix()
        for lineno, line in enumerate(path.read_text(encoding="utf-8", errors="ignore").splitlines(), 1):
            m = BEETLE_LEAK_RE.search(line)
            if m:
                errors.append(f"[beetle-leak] {rel}:{lineno} contains forbidden host-specific symbol '{m.group(0)}'")
    return errors


def check_dev_docs_index_parity(root: Path) -> list[str]:
    errors: list[str] = []
    dd = root / "dev-docs"
    readme = dd / "README.md"
    if not readme.is_file():
        return errors
    text = readme.read_text(encoding="utf-8", errors="ignore")
    for top_md in sorted(dd.glob("*.md")):
        if top_md.name == "README.md":
            continue
        if top_md.name not in text:
            errors.append(f"[dev-docs-index] dev-docs/{top_md.name} is not indexed in dev-docs/README.md")
    for lineno, line in enumerate(text.splitlines(), 1):
        for target in re.findall(r"\]\(([^)]+)\)", line):
            raw_target = target.strip()
            if not raw_target or raw_target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            rel_path = raw_target.split("#", 1)[0].strip()
            if not rel_path:
                continue
            if not (dd / rel_path).exists():
                errors.append(f"[dev-docs-index] dev-docs/README.md:{lineno} has broken link '{raw_target}'")
    return errors


def check_agents_md_size_budget(root: Path) -> list[str]:
    agents_md = root / "AGENTS.md"
    if not agents_md.is_file():
        return []
    size = len(agents_md.read_bytes())
    if size > AGENTS_MD_MAX_BYTES:
        return [
            f"[agents-budget] AGENTS.md is {size} bytes, exceeding {AGENTS_MD_MAX_BYTES}-byte safety limit "
            f"(24,000-byte Antigravity truncation cap)"
        ]
    return []


def _find_storage_reverse_deps(prod_only: str) -> list[tuple[int, str]]:
    hits: list[tuple[int, str]] = []
    for m in STORAGE_FORBIDDEN_DIRECT_RE.finditer(prod_only):
        hits.append((prod_only.count("\n", 0, m.start()) + 1, m.group(0)))
    for m in STORAGE_FORBIDDEN_GROUP_HEAD_RE.finditer(prod_only):
        depth = 1
        i = m.end()
        n = len(prod_only)
        while i < n and depth > 0:
            ch = prod_only[i]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
            i += 1
        body = prod_only[m.end() : i - 1 if depth == 0 else n]
        for fm in STORAGE_FORBIDDEN_MOD_RE.finditer(body):
            abs_pos = m.end() + fm.start()
            hits.append((prod_only.count("\n", 0, abs_pos) + 1, f"crate::{{{fm.group(0)}}}"))
    return hits


def check_storage_no_reverse_deps(root: Path) -> list[str]:
    errors: list[str] = []
    storage_dir = root / "crates/sdk/src/storage"
    if not storage_dir.is_dir():
        return errors
    for path in _walk_pruned(storage_dir, RUST_SKIP_DIRS, ".rs"):
        if path.name == "tests.rs" or path.name.endswith("_tests.rs"):
            continue
        raw = path.read_text(encoding="utf-8", errors="ignore")
        stripped = strip_rust_lexical(raw, keep_strings=False)
        prod_only = strip_cfg_test_items(stripped)
        rel = path.relative_to(root).as_posix()
        for lineno, sym in _find_storage_reverse_deps(prod_only):
            errors.append(
                f"[storage-reverse-dep] {rel}:{lineno} references forbidden upper layer '{sym}'"
            )
    return errors


def check_storage_line_budget(root: Path) -> list[str]:
    errors: list[str] = []
    storage_dir = root / "crates/sdk/src/storage"
    if not storage_dir.is_dir():
        return errors
    for path in _walk_pruned(storage_dir, RUST_SKIP_DIRS, ".rs"):
        if path.name == "tests.rs" or path.name.endswith("_tests.rs"):
            continue
        raw = path.read_text(encoding="utf-8", errors="ignore")
        masked = strip_rust_lexical(raw, keep_strings=False, preserve_width=True)
        spans = cfg_test_spans(masked)
        if spans:
            chunks: list[str] = []
            pos = 0
            for start, end in spans:
                chunks.append(raw[pos:start])
                pos = min(end, len(raw))
            chunks.append(raw[pos:])
            prod_source = "".join(chunks)
        else:
            prod_source = raw
        lines = len(prod_source.splitlines())
        if lines > STORAGE_MAX_FILE_PROD_LINES:
            rel = path.relative_to(root).as_posix()
            errors.append(
                f"[storage-line-budget] {rel} has {lines} prod lines (limit {STORAGE_MAX_FILE_PROD_LINES})"
            )
    return errors


def check_no_legacy_store_regression(root: Path) -> list[str]:
    errors: list[str] = []
    legacy_dir = root / "crates/sdk/src/store_internal"
    if legacy_dir.exists():
        errors.append(
            "[legacy-store-regression] retired directory crates/sdk/src/store_internal must not exist"
        )
    for path in _walk_pruned(root / "crates", frozenset({"target", ".git"})):
        rel = path.relative_to(root).as_posix()
        for lineno, line in enumerate(path.read_text(encoding="utf-8", errors="ignore").splitlines(), 1):
            m = LEGACY_STORE_RE.search(line)
            if m:
                errors.append(
                    f"[legacy-store-regression] {rel}:{lineno} contains retired legacy store symbol '{m.group(0)}'"
                )
    return errors


def check_no_unbounded_hotpath_namespace_scans(root: Path) -> list[str]:
    errors: list[str] = []
    for rel in HOTPATH_UNBOUNDED_SCAN_FILES:
        path = root / rel
        if not path.is_file():
            continue
        raw = path.read_text(encoding="utf-8", errors="ignore")
        stripped = strip_rust_lexical(raw, keep_strings=True)
        prod_only = strip_cfg_test_items(stripped)
        for m in HOTPATH_EMPTY_PREFIX_SCAN_RE.finditer(prod_only):
            lineno = prod_only.count("\n", 0, m.start()) + 1
            errors.append(
                f"[unbounded-hotpath-scan] {rel}:{lineno} performs full-namespace empty-prefix list_json_prefix(..., \"\")"
            )
    return errors


def _extract_balanced_body(text: str, open_pos: int, open_ch: str, close_ch: str) -> str:
    depth = 0
    i = open_pos
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return text[open_pos : i + 1]
        i += 1
    return text[open_pos:]


def check_no_raw_mor_namespace_bypass(root: Path) -> list[str]:
    errors: list[str] = []
    backend_rs = root / "crates/sdk/src/storage/backend.rs"
    if backend_rs.is_file():
        raw = backend_rs.read_text(encoding="utf-8", errors="ignore")
        prod = strip_cfg_test_items(strip_rust_lexical(raw, keep_strings=True))
        m = re.search(r"\bfn\s+validate_write_batch\b", prod)
        if not m:
            errors.append("[raw-mor-bypass] crates/sdk/src/storage/backend.rs missing validate_write_batch")
        else:
            brace = prod.find("{", m.end())
            body = _extract_balanced_body(prod, brace, "{", "}") if brace != -1 else ""
            if (
                "MEMORY_MUTATION_RECEIPT_NAMESPACE" not in body
                or "raw_mutation_receipt_namespace_forbidden" not in body
            ):
                errors.append(
                    "[raw-mor-bypass] crates/sdk/src/storage/backend.rs validate_write_batch must reject raw MEMORY_MUTATION_RECEIPT_NAMESPACE mutations"
                )
    crates_dir = root / "crates"
    if crates_dir.is_dir():
        for path in _walk_pruned(crates_dir, RUST_SKIP_DIRS, ".rs"):
            if path.name == "tests.rs" or path.name.endswith("_tests.rs"):
                continue
            raw = path.read_text(encoding="utf-8", errors="ignore")
            prod = strip_cfg_test_items(strip_rust_lexical(raw, keep_strings=True))
            if "store-open-" in prod:
                idx = prod.index("store-open-")
                lineno = prod.count("\n", 0, idx) + 1
                rel = path.relative_to(root).as_posix()
                errors.append(f"[raw-mor-bypass] {rel}:{lineno} contains forbidden 'store-open-' write")
            rel = path.relative_to(root).as_posix()
            if rel.startswith("crates/sdk/src/runtime/esp_compact/"):
                m = re.search(r'\bformat!\s*\(\s*"mor:', prod)
                if m:
                    lineno = prod.count("\n", 0, m.start()) + 1
                    errors.append(
                        f"[raw-mor-bypass] {rel}:{lineno} synthesizes fake MOR receipt via format!(\"mor:\")"
                    )
    return errors


def check_sqlite_open_nofollow_and_ddl_idempotence(root: Path) -> list[str]:
    errors: list[str] = []
    sqlite_dir = root / "crates/sdk/src/storage/sqlite"
    if sqlite_dir.is_dir():
        for path in _walk_pruned(sqlite_dir, RUST_SKIP_DIRS, ".rs"):
            if path.name == "tests.rs" or path.name.endswith("_tests.rs"):
                continue
            raw = path.read_text(encoding="utf-8", errors="ignore")
            prod = strip_cfg_test_items(strip_rust_lexical(raw, keep_strings=False))
            rel = path.relative_to(root).as_posix()
            for m in re.finditer(r"\bopen_with_flags\s*\(", prod):
                open_paren = m.end() - 1
                call_args = _extract_balanced_body(prod, open_paren, "(", ")")
                if "SQLITE_OPEN_NOFOLLOW" not in call_args:
                    lineno = prod.count("\n", 0, m.start()) + 1
                    errors.append(
                        f"[sqlite-nofollow-ddl] {rel}:{lineno} open_with_flags missing SQLITE_OPEN_NOFOLLOW"
                    )
    ddl_rs = root / "crates/sdk/src/storage/sqlite/ddl.rs"
    if ddl_rs.is_file():
        raw = ddl_rs.read_text(encoding="utf-8", errors="ignore")
        m = re.search(
            r'INDEXES_AND_VIEWS_DDL\s*:\s*&str\s*=\s*r(#*)"(.*?)"\1\s*;',
            raw,
            re.S,
        )
        if not m:
            errors.append("[sqlite-nofollow-ddl] crates/sdk/src/storage/sqlite/ddl.rs missing INDEXES_AND_VIEWS_DDL")
        else:
            ddl_body = m.group(2)
            base_line = raw.count("\n", 0, m.start(2)) + 1
            for cm in re.finditer(
                r"\bCREATE\s+(?:UNIQUE\s+)?(?:TABLE|INDEX|VIEW|TRIGGER)\b(?:\s+IF\s+NOT\s+EXISTS\b)?",
                ddl_body,
                re.I,
            ):
                if not re.search(r"\bIF\s+NOT\s+EXISTS\b", cm.group(0), re.I):
                    lineno = base_line + ddl_body.count("\n", 0, cm.start())
                    errors.append(
                        f"[sqlite-nofollow-ddl] crates/sdk/src/storage/sqlite/ddl.rs:{lineno} "
                        f"'{cm.group(0)}' missing IF NOT EXISTS"
                    )
    return errors


def check_no_raw_control_revision_json_docs_in_runtime(root: Path) -> list[str]:
    errors: list[str] = []
    runtime_dir = root / "crates/sdk/src/runtime"
    if not runtime_dir.is_dir():
        return errors
    pattern = re.compile(r"\bjson_docs\s*::<\s*[^>]*\bLongTermMemoryControlRevision\b")
    for path in _walk_pruned(runtime_dir, RUST_SKIP_DIRS, ".rs"):
        if path.name == "tests.rs" or path.name.endswith("_tests.rs"):
            continue
        raw = path.read_text(encoding="utf-8", errors="ignore")
        if "LongTermMemoryControlRevision" not in raw or "json_docs" not in raw:
            continue
        prod = strip_cfg_test_items(strip_rust_lexical(raw, keep_strings=False))
        rel = path.relative_to(root).as_posix()
        for m in pattern.finditer(prod):
            lineno = prod.count("\n", 0, m.start()) + 1
            errors.append(
                f"[raw-control-revision-scan] {rel}:{lineno} uses json_docs::<LongTermMemoryControlRevision> instead of materialized closure"
            )
    return errors


ANTI_HALLUCINATION_CHECKS: list[tuple[str, object]] = [
    ("workspace_crate_coverage", check_workspace_crate_coverage),
    ("no_prod_placeholders", check_no_prod_placeholders),
    ("no_public_dev_docs_leaks", check_no_public_dev_docs_leaks),
    ("no_zombie_build_scripts", check_no_zombie_build_scripts),
    ("portable_shell_grep", check_portable_shell_grep),
    ("no_beetle_product_leakage", check_no_beetle_product_leakage),
    ("dev_docs_index_parity", check_dev_docs_index_parity),
    ("agents_md_size_budget", check_agents_md_size_budget),
    ("storage_no_reverse_deps", check_storage_no_reverse_deps),
    ("storage_line_budget", check_storage_line_budget),
    ("no_legacy_store_regression", check_no_legacy_store_regression),
    ("no_unbounded_hotpath_namespace_scans", check_no_unbounded_hotpath_namespace_scans),
    ("no_raw_mor_namespace_bypass", check_no_raw_mor_namespace_bypass),
    ("sqlite_open_nofollow_and_ddl_idempotence", check_sqlite_open_nofollow_and_ddl_idempotence),
    ("no_raw_control_revision_json_docs_in_runtime", check_no_raw_control_revision_json_docs_in_runtime),
]


def run_all_checks(root: Path) -> list[str]:
    all_errors: list[str] = []
    for name, fn in ANTI_HALLUCINATION_CHECKS:
        errs = fn(root)
        if errs:
            all_errors.extend(errs)
        else:
            print(f"[anti-hallucination] OK {name}")
    return all_errors


def main() -> int:
    root = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else REPO_ROOT
    errors = run_all_checks(root)
    if errors:
        for err in errors:
            print(err, file=sys.stderr)
        print(f"[anti-hallucination] FAIL: {len(errors)} violation(s) found.", file=sys.stderr)
        return 1
    names = ", ".join(name for name, _ in ANTI_HALLUCINATION_CHECKS)
    print(f"[anti-hallucination] PASS: verified {len(ANTI_HALLUCINATION_CHECKS)} deterministic clauses ({names}).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
