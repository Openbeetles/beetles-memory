#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

fail() {
  echo "P5 cleanup contract failed: $*" >&2
  exit 1
}

expect_fail() {
  local output_file="$1"
  shift
  if "$@" >"$output_file" 2>&1; then
    cat "$output_file" >&2
    fail "command unexpectedly succeeded: $*"
  fi
}

test -f scripts/reset_development_runtime_memory.sh

if rg -n "sdk_projection_text_parts|render_sdk_projection_block|legacy_flat_projection|flat_projection_compat|use_flat_projection" crates/sdk/src crates/llm-gateway/src; then
  fail "old flat projection renderer or compatibility switch is still present"
fi

if rg -n "没有 commit 当前 user/assistant turn|GatewayMaintenancePlan 只把|MemoryRuntime::maintain\(\) 会读取" dev-docs/specs/memory/post-turn-memory-governance-plan.md; then
  fail "post-turn plan still treats the closed gateway commit gap as current"
fi
rg -Fq "project -> upstream -> finalize_turn" dev-docs/specs/memory/post-turn-memory-governance-plan.md

tmp_root="$(mktemp -d "${TMPDIR:-/tmp}/bm-p5-reset-contract.XXXXXX")"
trap 'chmod -R u+w "$tmp_root" 2>/dev/null || true; rm -rf "$tmp_root"' EXIT
out="$tmp_root/out.txt"

store="$tmp_root/runtime-store"
mkdir -p "$store/kv/session" "$store/blob/private_garden" "$store/events" "$store/snapshots"
printf '{"schema_id":"beetle_memory_store_v1"}\n' >"$store/manifest.json"
printf '{"turn":"old"}\n' >"$store/kv/session/chat.json"
printf '{"event":"old"}\n' >"$store/events/events.jsonl"

expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$store"
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$store" --backend file
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$store" --backend sqlite --apply --confirm-development-reset
test -f "$store/kv/session/chat.json"
test -f "$store/events/events.jsonl"
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --backend sqlite
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$PWD" --backend sqlite
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$PWD/dev-docs" --backend sqlite
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$PWD/fixtures" --backend sqlite

case "$(uname -s)" in
  Darwin) export BM_HOST_PROFILE=profile-desktop-macos-standalone-memory ;;
  Linux) export BM_HOST_PROFILE=profile-desktop-linux-embedded-sdk ;;
  *) fail "this gate requires a native development profile" ;;
esac
sqlite="$tmp_root/memory"
cargo run --locked --quiet -p bm-cli --no-default-features --features "$BM_HOST_PROFILE" --bin bm -- \
  memory capabilities --profile "$BM_HOST_PROFILE" --store-sqlite "$sqlite" >/dev/null
cp "$sqlite" "$tmp_root/expected"

foreign="$tmp_root/foreign.sqlite3"
python3 - "$foreign" <<'PYTHON'
import sqlite3
import sys
with sqlite3.connect(sys.argv[1]) as connection:
    connection.execute("CREATE TABLE foreign_owner (id INTEGER PRIMARY KEY)")
PYTHON
cp "$foreign" "$tmp_root/foreign-before"
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$foreign" --apply --confirm-development-reset
grep -Fq 'stage: storage_sqlite_open' "$out"
grep -Fq 'unsupported_store_schema_version' "$out"
cmp "$foreign" "$tmp_root/foreign-before"

outdated="$tmp_root/outdated.sqlite3"
cp "$sqlite" "$outdated"
python3 - "$outdated" <<'PYTHON'
import sqlite3
import sys
with sqlite3.connect(sys.argv[1]) as connection:
    connection.execute("UPDATE bm_meta SET schema_version = schema_version - 1")
PYTHON
cp "$outdated" "$tmp_root/outdated-before"
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$outdated" --apply --confirm-development-reset
grep -Fq 'stage: storage_sqlite_open' "$out"
grep -Fq 'unsupported_store_schema_version' "$out"
cmp "$outdated" "$tmp_root/outdated-before"

expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$sqlite" --apply
touch "$sqlite-journal"
expect_fail "$out" bash scripts/reset_development_runtime_memory.sh --target "$sqlite" --apply --confirm-development-reset
rm "$sqlite-journal"
bash scripts/reset_development_runtime_memory.sh --target "$sqlite" --backend sqlite >"$out"
grep -Fq "mode=dry-run" "$out"
grep -Fq "backend=sqlite" "$out"
cmp "$sqlite" "$tmp_root/expected"

bash scripts/reset_development_runtime_memory.sh --target "$sqlite" --backend sqlite --apply --confirm-development-reset >"$out"
grep -Fq "mode=apply" "$out"
grep -Fq "after_entries=0" "$out"
backup="$(sed -n 's/^backup_path=//p' "$out")"
cmp "$backup/$(basename "$sqlite")" "$tmp_root/expected"
test ! -e "$sqlite"

cargo test --locked -p bm-sdk --features nonproduction-replay-harness --test projection_audit_contract empty_store_projection_degrades_without_inventing_personality
cargo test --locked -p bm-sdk --features nonproduction-replay-harness --test projection_audit_contract empty_store_greeting_projection_does_not_leak_identity_meta_terms
cargo test --locked -p bm-sdk --features nonproduction-replay-harness --test sdk_runtime_flow runtime_projection_includes_private_planes_when_policy_allows_it
