#!/usr/bin/env python3
"""Unit and negative-trap tests for check_anti_hallucination.py and cargo_test_nonempty.sh."""
from __future__ import annotations

import os
import re
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
SCRIPTS_DIR = TESTS_DIR.parent
REPO_ROOT = SCRIPTS_DIR.parent
sys.dont_write_bytecode = True
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import check_anti_hallucination as gate  # noqa: E402


def _make_clean_repo(root: Path) -> None:
    (root / "Cargo.toml").write_text(
        '[workspace]\nmembers = ["crates/core"]\n',
        encoding="utf-8",
    )
    (root / "Cargo.lock").write_text("# lock\n", encoding="utf-8")
    (root / "AGENTS.md").write_text("# Agent Rules\n", encoding="utf-8")
    (root / "README.md").write_text("# Public README\n", encoding="utf-8")
    (root / "docs").mkdir(parents=True)
    (root / "docs/guide.md").write_text("# Public Guide\n", encoding="utf-8")
    (root / "crates/core/src").mkdir(parents=True)
    (root / "crates/core/Cargo.toml").write_text('[package]\nname = "bm-core"\n', encoding="utf-8")
    (root / "crates/core/src/lib.rs").write_text(
        'pub fn ok() -> i32 { 1 }\n'
        '#[cfg(test)]\n'
        'mod tests {\n'
        '    #[test]\n'
        '    fn ignores_test_only_traps() {\n'
        '        let _p = "dev-docs/internal.md";\n'
        '        if false { todo!("test only"); }\n'
        '    }\n'
        '}\n',
        encoding="utf-8",
    )
    (root / "dev-docs").mkdir(parents=True)
    (root / "dev-docs/README.md").write_text("[const](./const.md)\n", encoding="utf-8")
    (root / "dev-docs/const.md").write_text("# Const\n", encoding="utf-8")
    (root / "scripts").mkdir(parents=True)
    (root / "scripts/good.sh").write_text("#!/usr/bin/env bash\nrg '\\bfoo\\b' crates/\n", encoding="utf-8")


class AntiHallucinationGateTests(unittest.TestCase):
    def test_clean_fixture_passes_all_clauses(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            self.assertEqual(gate.run_all_checks(root), [])

    def test_workspace_crate_coverage_catches_orphan_and_stale(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            (root / "crates/shadow").mkdir(parents=True)
            (root / "crates/shadow/Cargo.toml").write_text('[package]\nname = "shadow"\n', encoding="utf-8")
            (root / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["crates/core", "crates/missing"]\n',
                encoding="utf-8",
            )
            errs = gate.check_workspace_crate_coverage(root)
            self.assertTrue(any("crates/shadow" in e for e in errs))
            self.assertTrue(any("crates/missing" in e for e in errs))

    def test_no_prod_placeholders_catches_prod_and_ignores_cfg_test(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            self.assertEqual(gate.check_no_prod_placeholders(root), [])
            (root / "crates/core/src/bad.rs").write_text(
                "pub fn broken() { unimplemented!(\"wip\") }\n"
                "pub fn brk2() { todo![] }\n"
                "pub fn brk3() { todo!{} }\n"
                "pub fn brk4() { unimplemented!{} }\n"
                "pub fn brk5() { todo ! () }\n",
                encoding="utf-8",
            )
            errs = gate.check_no_prod_placeholders(root)
            self.assertEqual(len(errs), 5)
            self.assertIn("crates/core/src/bad.rs:1", errs[0])

    def test_cfg_test_param_without_trailing_comma_does_not_swallow_prod_body(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            (root / "crates/core/src/param_trap.rs").write_text(
                "pub fn prod_fn(x: i32, #[cfg(test)] _debug_flag: bool) {\n"
                "    // dev-docs/secret.md\n"
                "    let _ = x;\n"
                "    todo!(\"PRODUCTION STUB\");\n"
                "}\n",
                encoding="utf-8",
            )
            self.assertEqual(len(gate.check_no_prod_placeholders(root)), 1)
            self.assertEqual(len(gate.check_no_public_dev_docs_leaks(root)), 1)

    def test_no_public_dev_docs_leaks_catches_docs_and_prod_rust(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            self.assertEqual(gate.check_no_public_dev_docs_leaks(root), [])
            (root / "docs/guide.md").write_text("See dev-docs/secret.md\n", encoding="utf-8")
            (root / "crates/core/src/lib.rs").write_text(
                "// internal ref: dev-docs/secret.md\npub fn x() {}\n",
                encoding="utf-8",
            )
            errs = gate.check_no_public_dev_docs_leaks(root)
            self.assertEqual(len(errs), 2)

    def test_no_zombie_build_scripts_catches_unconsumed_env(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            (root / "crates/core/build.rs").write_text(
                'fn main() {\n'
                '    println!("cargo:rustc-env=USED_VAR=1");\n'
                '    println!("cargo:rustc-env=USED_MSG_VAR=1");\n'
                '    println!("cargo::rustc-env=ZOMBIE_VAR=2");\n'
                '}\n',
                encoding="utf-8",
            )
            (root / "crates/core/src/lib.rs").write_text(
                'pub const V: &str = env!("USED_VAR");\n'
                'pub const M: &str = env!("USED_MSG_VAR", "must set USED_MSG_VAR");\n',
                encoding="utf-8",
            )
            errs = gate.check_no_zombie_build_scripts(root)
            self.assertEqual(len(errs), 1)
            self.assertIn("ZOMBIE_VAR", errs[0])

    def test_portable_shell_grep_catches_gnu_word_boundary(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            (root / "scripts/bad.sh").write_text(
                "#!/usr/bin/env bash\n# grep '\\bignored\\b'\ngrep -E '\\bfoo\\b' crates/\n",
                encoding="utf-8",
            )
            errs = gate.check_portable_shell_grep(root)
            self.assertEqual(len(errs), 1)
            self.assertIn("scripts/bad.sh:3", errs[0])

    def test_no_beetle_product_leakage_catches_forbidden_symbol(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            (root / "crates/core/src/leak.rs").write_text(
                "pub const K: &str = \"SourceKind::Beetle\";\n",
                encoding="utf-8",
            )
            errs = gate.check_no_beetle_product_leakage(root)
            self.assertEqual(len(errs), 1)
            self.assertIn("SourceKind::Beetle", errs[0])

    def test_dev_docs_index_parity_catches_unindexed_and_broken_link(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            (root / "dev-docs/orphan.md").write_text("# Orphan\n", encoding="utf-8")
            (root / "dev-docs/README.md").write_text(
                "[const](./const.md)\n[missing](./gone.md)\n",
                encoding="utf-8",
            )
            errs = gate.check_dev_docs_index_parity(root)
            self.assertTrue(any("orphan.md" in e for e in errs))
            self.assertTrue(any("gone.md" in e for e in errs))

    def test_agents_md_size_budget_catches_oversized_and_skips_missing(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            (root / "AGENTS.md").unlink()
            self.assertEqual(gate.check_agents_md_size_budget(root), [])
            (root / "AGENTS.md").write_bytes(b"a" * (gate.AGENTS_MD_MAX_BYTES + 1))
            errs = gate.check_agents_md_size_budget(root)
            self.assertEqual(len(errs), 1)

    def test_storage_no_reverse_deps_catches_prod_and_ignores_comments(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            storage = root / "crates/sdk/src/storage"
            storage.mkdir(parents=True)
            (storage / "mod.rs").write_text(
                "//! Zero reverse deps on crate::runtime or crate::ops.\n"
                "pub fn ok() {}\n",
                encoding="utf-8",
            )
            self.assertEqual(gate.check_storage_no_reverse_deps(root), [])
            (storage / "bad.rs").write_text(
                "use crate::runtime::foo;\n"
                "use crate::store_internal::bar;\n"
                "use crate::{storage::ok, ops::bad};\n"
                "use crate::{\n"
                "    storage::{ok2, nested::ok3},\n"
                "    learning::bad2,\n"
                "};\n",
                encoding="utf-8",
            )
            errs = gate.check_storage_no_reverse_deps(root)
            self.assertEqual(len(errs), 4)

    def test_storage_line_budget_enforces_per_file_prod_limit_without_total_cap(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            storage = root / "crates/sdk/src/storage"
            storage.mkdir(parents=True)
            (storage / "huge.rs").write_text("pub fn a() {}\n" * 801, encoding="utf-8")
            errs = gate.check_storage_line_budget(root)
            self.assertEqual(len(errs), 1)
            self.assertIn("huge.rs", errs[0])
            (storage / "huge.rs").unlink()
            # Inline #[cfg(test)] lines must be excluded from the 800-line prod limit.
            (storage / "with_tests.rs").write_text(
                ("pub fn a() {}\n" * 750)
                + "#[cfg(test)]\nmod tests {\n"
                + ("    fn t() {}\n" * 100)
                + "}\n",
                encoding="utf-8",
            )
            self.assertEqual(gate.check_storage_line_budget(root), [])
            # More than 9,500 total lines across modular <=800-line files is allowed.
            for i in range(13):
                (storage / f"m{i}.rs").write_text("pub fn a() {}\n" * 750, encoding="utf-8")
            self.assertEqual(gate.check_storage_line_budget(root), [])

    def test_no_legacy_store_regression_catches_dir_and_symbols(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            self.assertEqual(gate.check_no_legacy_store_regression(root), [])
            legacy_dir = root / "crates/sdk/src/store_internal"
            legacy_dir.mkdir(parents=True)
            (legacy_dir / "mod.rs").write_text("pub fn old() {}\n", encoding="utf-8")
            errs_dir = gate.check_no_legacy_store_regression(root)
            self.assertTrue(any("crates/sdk/src/store_internal" in e for e in errs_dir))
            (legacy_dir / "mod.rs").unlink()
            legacy_dir.rmdir()
            symbols = [
                "metered_vfs",
                "StoreOpenClosureCertificate",
                "closure_certificate_digest",
                "open_event_id",
                "MemoryMutationAuditRecord",
                "MEMORY_MUTATION_AUDIT_NAMESPACE",
                "validate_pair_with_audit",
                "store_internal",
                "bm_store_root",
                "bm_kv_rows",
                "bm_archive_clock",
                "bm_archive_generations",
                "bm_snapshot_manifest",
                "reclaim_retired_archive_batch",
                "SealedSoulView",
                "RejectingContinuitySoulImportStore",
                "sealed_soul_store_write_error",
                "legacy_governance_queue_reset_required",
                "legacy_reset_required",
                "retired_bridges",
                "legacy_relationship_constitution_error",
                "legacy_turn_continuity_evidence_error",
            ]
            (root / "crates/core/src/regress.rs").write_text(
                "\n".join(f"const S{i}: &str = \"{sym}\";" for i, sym in enumerate(symbols[:6]))
                + "\n",
                encoding="utf-8",
            )
            test_dir = root / "crates/core/tests"
            test_dir.mkdir(parents=True)
            (test_dir / "regress_test.rs").write_text(
                "\n".join(f"const T{i}: &str = \"{sym}\";" for i, sym in enumerate(symbols[6:]))
                + "\n",
                encoding="utf-8",
            )
            errs = gate.check_no_legacy_store_regression(root)
            self.assertEqual(len(errs), len(symbols))
            for sym in symbols:
                self.assertTrue(any(sym in e for e in errs), f"missing regression catch for {sym}")

    def test_no_unbounded_hotpath_namespace_scans_catches_empty_prefix(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            target = root / "crates/sdk/src/runtime/soul_store/read_snapshot.rs"
            target.parent.mkdir(parents=True)
            target.write_text(
                'pub fn clean(snap: &S, p: &str) { let _ = snap.list_json_prefix("ns", p); }\n'
                '#[cfg(test)]\n'
                'mod tests {\n'
                '    fn ok_in_test(snap: &S) { let _ = snap.list_json_prefix("ns", ""); }\n'
                '}\n',
                encoding="utf-8",
            )
            self.assertEqual(gate.check_no_unbounded_hotpath_namespace_scans(root), [])
            target.write_text(
                'pub fn bad(snap: &S, ns: &str) { let _ = snap.list_json_prefix(ns, ""); }\n',
                encoding="utf-8",
            )
            pristine = root / "crates/sdk/src/runtime/soul_store/pristine_verify.rs"
            pristine.write_text(
                'pub fn bad2(snap: &S, ns: &str) { let _ = snap.list_json_prefix(ns, ""); }\n',
                encoding="utf-8",
            )
            ev_post = root / "crates/sdk/src/runtime/scoped_adapters/evidence_post_image.rs"
            ev_post.parent.mkdir(parents=True, exist_ok=True)
            ev_post.write_text(
                'pub fn bad3(snap: &S, ns: &str) { let _ = snap.list_json_prefix(ns, ""); }\n',
                encoding="utf-8",
            )
            tx_val = root / "crates/sdk/src/runtime/perception_store/tx_validator.rs"
            tx_val.parent.mkdir(parents=True, exist_ok=True)
            tx_val.write_text(
                'pub fn bad4(snap: &S, ns: &str) { let _ = snap.list_json_prefix(ns, ""); }\n',
                encoding="utf-8",
            )
            stream_imp = root / "crates/sdk/src/runtime/archive_engine/stream_import.rs"
            stream_imp.parent.mkdir(parents=True, exist_ok=True)
            stream_imp.write_text(
                'pub fn bad5(snap: &S, ns: &str) { let _ = snap.list_json_prefix(ns, ""); }\n',
                encoding="utf-8",
            )
            cap_store = root / "crates/sdk/src/runtime/scoped_adapters/capsule_store.rs"
            cap_store.parent.mkdir(parents=True, exist_ok=True)
            cap_store.write_text(
                'pub fn bad6(snap: &S, ns: &str) { let _ = snap.list_json_prefix(ns, ""); }\n',
                encoding="utf-8",
            )
            root_inspect = root / "crates/sdk/src/runtime/archive_engine/root_inspect.rs"
            root_inspect.parent.mkdir(parents=True, exist_ok=True)
            root_inspect.write_text(
                'pub fn bad7(snap: &S, ns: &str) { let _ = snap.list_json_prefix(ns, ""); }\n',
                encoding="utf-8",
            )
            errs = gate.check_no_unbounded_hotpath_namespace_scans(root)
            self.assertEqual(len(errs), 7)
            self.assertTrue(any("read_snapshot.rs:1" in e for e in errs))
            self.assertTrue(any("pristine_verify.rs:1" in e for e in errs))
            self.assertTrue(any("evidence_post_image.rs:1" in e for e in errs))
            self.assertTrue(any("tx_validator.rs:1" in e for e in errs))
            self.assertTrue(any("stream_import.rs:1" in e for e in errs))
            self.assertTrue(any("capsule_store.rs:1" in e for e in errs))
            self.assertTrue(any("root_inspect.rs:1" in e for e in errs))

    def test_no_raw_mor_namespace_bypass_catches_missing_guard_and_store_open(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            backend = root / "crates/sdk/src/storage/backend.rs"
            backend.parent.mkdir(parents=True)
            backend.write_text(
                'pub fn validate_write_batch() {\n'
                '    let _ = (MEMORY_MUTATION_RECEIPT_NAMESPACE, "raw_mutation_receipt_namespace_forbidden");\n'
                '}\n',
                encoding="utf-8",
            )
            self.assertEqual(gate.check_no_raw_mor_namespace_bypass(root), [])
            backend.write_text("pub fn validate_write_batch() {}\n", encoding="utf-8")
            esp = root / "crates/sdk/src/runtime/esp_compact/store.rs"
            esp.parent.mkdir(parents=True)
            esp.write_text('pub fn open() { let _ = "store-open-1"; }\n', encoding="utf-8")
            esp_soul = root / "crates/sdk/src/runtime/esp_compact/soul_lifecycle.rs"
            esp_soul.write_text('pub fn fake() { let _ = format!("mor:{}", 1); }\n', encoding="utf-8")
            esp_rel = root / "crates/sdk/src/runtime/esp_compact/soul_relationship.rs"
            esp_rel.write_text(
                'pub fn fake_wrapped(x: &str) {\n'
                '    let _ = format!(\n'
                '        "mor:{}",\n'
                '        x\n'
                '    );\n'
                '}\n',
                encoding="utf-8",
            )
            errs = gate.check_no_raw_mor_namespace_bypass(root)
            self.assertEqual(len(errs), 4)
            self.assertTrue(any("validate_write_batch" in e for e in errs))
            self.assertTrue(any("store-open-" in e for e in errs))
            self.assertTrue(any("soul_lifecycle.rs:1" in e for e in errs))
            self.assertTrue(any("soul_relationship.rs:2" in e for e in errs))

    def test_sqlite_open_nofollow_and_ddl_idempotence_catches_missing_clauses(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_clean_repo(root)
            sqlite_dir = root / "crates/sdk/src/storage/sqlite"
            sqlite_dir.mkdir(parents=True)
            (sqlite_dir / "mod.rs").write_text(
                "fn ok() { Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW); }\n",
                encoding="utf-8",
            )
            (sqlite_dir / "ddl.rs").write_text(
                'pub(crate) const INDEXES_AND_VIEWS_DDL: &str = r#"\n'
                'CREATE INDEX IF NOT EXISTS i1 ON bm_kv(key);\n'
                'CREATE TRIGGER IF NOT EXISTS t1 AFTER INSERT ON bm_kv BEGIN SELECT 1; END;\n'
                '"#;\n',
                encoding="utf-8",
            )
            self.assertEqual(gate.check_sqlite_open_nofollow_and_ddl_idempotence(root), [])
            (sqlite_dir / "mod.rs").write_text(
                "fn bad() { Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY); }\n",
                encoding="utf-8",
            )
            (sqlite_dir / "ddl.rs").write_text(
                'pub(crate) const INDEXES_AND_VIEWS_DDL: &str = r#"\n'
                'CREATE INDEX i1 ON bm_kv(key);\n'
                'CREATE TABLE bm_t (a INT);\n'
                '"#;\n',
                encoding="utf-8",
            )
            errs = gate.check_sqlite_open_nofollow_and_ddl_idempotence(root)
            self.assertEqual(len(errs), 3)
            self.assertTrue(any("SQLITE_OPEN_NOFOLLOW" in e for e in errs))
            self.assertTrue(any("CREATE INDEX" in e for e in errs))
            self.assertTrue(any("CREATE TABLE" in e for e in errs))

    def test_no_raw_control_revision_json_docs_in_runtime(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            runtime_dir = root / "crates/sdk/src/runtime"
            runtime_dir.mkdir(parents=True)
            (runtime_dir / "procedural.rs").write_text(
                "fn ok(view: &View) { let _ = view.long_term_owner_closure(&owner); }\n"
                "#[cfg(test)]\n"
                "mod tests { fn ok_test(view: &View) { let _ = view.json_docs::<LongTermMemoryControlRevision>(NS); } }\n",
                encoding="utf-8",
            )
            self.assertEqual(gate.check_no_raw_control_revision_json_docs_in_runtime(root), [])
            (runtime_dir / "bad.rs").write_text(
                "fn bad(view: &View) {\n"
                "    let _ = view.json_docs::<bm_core::memory::LongTermMemoryControlRevision>(NS);\n"
                "}\n",
                encoding="utf-8",
            )
            errs = gate.check_no_raw_control_revision_json_docs_in_runtime(root)
            self.assertEqual(len(errs), 1)
            self.assertIn("raw-control-revision-scan", errs[0])


class CargoTestNonemptyTests(unittest.TestCase):
    SCRIPT = SCRIPTS_DIR / "cargo_test_nonempty.sh"

    def _run_with_mock_cargo(
        self, args: list[str], mock_stdout: str, mock_exit: int = 0
    ) -> tuple[subprocess.CompletedProcess[str], str]:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            log_file = td_path / "cargo_args.log"
            mock_cargo = td_path / "cargo"
            mock_cargo.write_text(
                "#!/usr/bin/env bash\n"
                f"printf '%s\\n' \"$*\" > \"{log_file}\"\n"
                "cat <<'EOF'\n"
                f"{mock_stdout}"
                "EOF\n"
                f"exit {mock_exit}\n",
                encoding="utf-8",
            )
            mock_cargo.chmod(mock_cargo.stat().st_mode | stat.S_IXUSR)
            env = dict(os.environ)
            env["PATH"] = f"{td_path}:{env.get('PATH', '')}"
            proc = subprocess.run(
                ["bash", str(self.SCRIPT), *args],
                capture_output=True,
                text=True,
                env=env,
                check=False,
            )
            logged = log_file.read_text(encoding="utf-8").strip() if log_file.is_file() else ""
            return proc, logged

    def test_injects_single_locked_flag(self) -> None:
        out = "test foo ... ok\ntest result: ok. 1 passed; 0 failed;\n"
        proc1, args1 = self._run_with_mock_cargo(["-p", "bm-core", "foo"], out)
        self.assertEqual(proc1.returncode, 0)
        self.assertEqual(args1.split().count("--locked"), 1)

        proc2, args2 = self._run_with_mock_cargo(["--locked", "-p", "bm-core", "foo"], out)
        self.assertEqual(proc2.returncode, 0)
        self.assertEqual(args2.split().count("--locked"), 1)

    def test_fails_on_zero_passed_tests(self) -> None:
        out = "running 0 tests\ntest result: ok. 0 passed; 0 failed;\n"
        proc, _ = self._run_with_mock_cargo(["-p", "bm-core", "missing_case"], out)
        self.assertNotEqual(proc.returncode, 0)

    def test_fails_when_second_filter_matches_nothing(self) -> None:
        out = "test foo_case ... ok\ntest result: ok. 1 passed; 0 failed;\n"
        proc, _ = self._run_with_mock_cargo(["-p", "bm-core", "--", "foo_case", "bar_case"], out)
        self.assertNotEqual(proc.returncode, 0)

    def test_passes_with_ansi_colors_and_all_filters_matched(self) -> None:
        out = "test foo_case ... \x1b[32mok\x1b[0m\ntest result: \x1b[32mok\x1b[0m. 1 passed; 0 failed;\n"
        proc, _ = self._run_with_mock_cargo(["-p", "bm-core", "foo_case"], out)
        self.assertEqual(proc.returncode, 0)

    def test_exact_rejects_substring_and_accepts_exact_match(self) -> None:
        out_sub = "test foo_extra ... ok\ntest result: ok. 1 passed; 0 failed;\n"
        proc_sub, _ = self._run_with_mock_cargo(["-p", "bm-core", "--", "--exact", "foo"], out_sub)
        self.assertNotEqual(proc_sub.returncode, 0)

        out_exact = "test foo ... ok\ntest result: ok. 1 passed; 0 failed;\n"
        proc_exact, _ = self._run_with_mock_cargo(["-p", "bm-core", "--", "--exact", "foo"], out_exact)
        self.assertEqual(proc_exact.returncode, 0)

    def test_propagates_underlying_cargo_nonzero_exit(self) -> None:
        out = "error: compile failed\n"
        proc, _ = self._run_with_mock_cargo(["-p", "bm-core"], out, mock_exit=101)
        self.assertEqual(proc.returncode, 101)

    def test_report_time_is_boolean_and_does_not_swallow_filter_or_exact(self) -> None:
        out = "test real_test ... ok\ntest result: ok. 1 passed; 0 failed;\n"
        proc_ghost, _ = self._run_with_mock_cargo(
            ["-p", "bm-core", "real_test", "--", "--report-time", "GHOST_FILTER"], out
        )
        self.assertNotEqual(proc_ghost.returncode, 0)

        out_sub = "test foo_extra ... ok\ntest result: ok. 1 passed; 0 failed;\n"
        proc_exact, _ = self._run_with_mock_cargo(
            ["-p", "bm-core", "--", "--report-time", "--exact", "foo"], out_sub
        )
        self.assertNotEqual(proc_exact.returncode, 0)

    def test_handles_exclude_manifest_short_flag_and_doctest_names(self) -> None:
        out = "test real_test ... ok\ntest result: ok. 1 passed; 0 failed;\n"
        proc_excl, _ = self._run_with_mock_cargo(
            ["--workspace", "--exclude", "bm-cli", "-m", "Cargo.toml", "real_test"], out
        )
        self.assertEqual(proc_excl.returncode, 0)

        out_doc = (
            "test crates/core/src/lib.rs - my_func (line 12) ... ok\n"
            "test result: ok. 1 passed; 0 failed;\n"
        )
        proc_doc, _ = self._run_with_mock_cargo(["-p", "bm-core", "--doc", "my_func"], out_doc)
        self.assertEqual(proc_doc.returncode, 0)

    def test_script_satisfies_release_surface_locked_cargo_regex(self) -> None:
        cargo_re = re.compile(r"(^|[ \t])cargo (check|test|clippy|build|tree|run|doc|publish)([ \t]|$)")
        for lineno, line in enumerate(self.SCRIPT.read_text(encoding="utf-8").splitlines(), 1):
            if cargo_re.search(line):
                self.assertIn("--locked", line, f"line {lineno} violates check_release_surface.sh --locked gate")


if __name__ == "__main__":
    unittest.main()
