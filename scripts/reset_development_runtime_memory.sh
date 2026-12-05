#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
repo_root="$(pwd -P)"

usage() {
  cat <<'EOF'
Usage:
  bash scripts/reset_development_runtime_memory.sh --target <path> [--backend sqlite] [--dry-run]
  bash scripts/reset_development_runtime_memory.sh --target <path> [--backend sqlite] --apply --confirm-development-reset

This is a development-only operator tool. It resets the active runtime memory
store path by moving the current data to a timestamped backup. Dry-run is the
default. No data is moved unless both --apply and --confirm-development-reset
are present. Stop the host before resetting an offline SQLite store. Set
BM_HOST_PROFILE to the Cargo profile that created it when it differs from the
native default.
EOF
}

fail() {
  echo "reset_development_runtime_memory: $*" >&2
  exit 1
}

target=""
backend="sqlite"
mode="dry-run"
confirmed="false"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      shift
      [[ $# -gt 0 ]] || fail "--target requires a path"
      target="$1"
      ;;
    --backend)
      shift
      [[ $# -gt 0 ]] || fail "--backend requires sqlite"
      backend="$1"
      ;;
    --dry-run)
      mode="dry-run"
      ;;
    --apply)
      mode="apply"
      ;;
    --confirm-development-reset)
      confirmed="true"
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      fail "unknown argument: $1"
      ;;
  esac
  shift
done

[[ -n "$target" ]] || fail "--target is required"
case "$backend" in
  sqlite) ;;
  *) fail "--backend must be sqlite" ;;
esac
if [[ "$mode" == "apply" && "$confirmed" != "true" ]]; then
  fail "--apply requires --confirm-development-reset"
fi

canonical_path() {
  local path="$1"
  if [[ -d "$path" ]]; then
    (cd "$path" && pwd -P)
    return
  fi
  local parent
  local base
  parent="$(dirname "$path")"
  base="$(basename "$path")"
  [[ -d "$parent" ]] || fail "target parent does not exist: $parent"
  printf '%s/%s\n' "$(cd "$parent" && pwd -P)" "$base"
}

[[ -e "$target" ]] || fail "target does not exist: $target"
target_abs="$(canonical_path "$target")"

refuse_target() {
  local path="$1"
  [[ "$path" != "/" ]] || fail "refusing to reset filesystem root"
  [[ "$path" != "$HOME" ]] || fail "refusing to reset HOME"
  [[ "$path" != "$repo_root" ]] || fail "refusing to reset repository root"

  case "$path" in
    "$repo_root/.git"|"$repo_root/.git/"*) fail "refusing to reset git metadata" ;;
    "$repo_root/dev-docs"|"$repo_root/dev-docs/"*) fail "refusing to reset dev-docs truth source" ;;
    "$repo_root/fixtures"|"$repo_root/fixtures/"*) fail "refusing to reset fixtures truth source" ;;
    "$repo_root/crates"|"$repo_root/crates/"*) fail "refusing to reset source crates" ;;
    "$repo_root/apps"|"$repo_root/apps/"*) fail "refusing to reset app source" ;;
    "$repo_root/scripts"|"$repo_root/scripts/"*) fail "refusing to reset scripts" ;;
    "$repo_root/Cargo.toml"|"$repo_root/Cargo.lock") fail "refusing to reset source files" ;;
  esac

  if [[ "$path" == "$repo_root/"* && "$path" != "$repo_root/target/"* ]]; then
    fail "repository-local reset targets must live under target/"
  fi
}

refuse_target "$target_abs"
[[ -f "$target_abs" && ! -L "$target_abs" ]] || fail "expected an ordinary SQLite database file"

require_offline_database() {
  for suffix in "-journal" "-wal" "-shm"; do
    if [[ -e "$target_abs$suffix" || -L "$target_abs$suffix" ]]; then
      fail "SQLite sidecar present; stop the host and finish recovery before resetting"
    fi
  done
}

database_identity() {
  python3 - "$target_abs" <<'PYTHON'
import os
import sys
st = os.stat(sys.argv[1], follow_symlinks=False)
print(st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns)
PYTHON
}

require_offline_database
original_identity="$(database_identity)"
profile="${BM_HOST_PROFILE:-}"
if [[ -z "$profile" ]]; then
  case "$(uname -s)" in
    Darwin) profile="profile-desktop-macos-standalone-memory" ;;
    Linux) profile="profile-desktop-linux-embedded-sdk" ;;
    *) fail "set BM_HOST_PROFILE to the native development store profile" ;;
  esac
fi

# Open a private copy through the SDK so a dry run never opens the operator's
# database for writing. The SDK owns schema, profile, and closure validation.
probe_dir="$(mktemp -d "${TMPDIR:-/tmp}/bm-reset-probe.XXXXXX")"
trap 'rm -rf "$probe_dir"' EXIT
probe_dir="$(cd "$probe_dir" && pwd -P)"
cp "$target_abs" "$probe_dir/memory.sqlite3"
cargo run --locked --quiet -p bm-cli --no-default-features --features "$profile" --bin bm -- \
  memory capabilities --profile "$profile" --store-sqlite "$probe_dir/memory.sqlite3" >/dev/null \
  || fail "could not validate the target as a current Beetle Memory SQLite database for $profile"

printf 'mode=%s\nbackend=sqlite\ntarget=%s\ncanonical_target=%s\nbefore_entries=1\n' "$mode" "$target" "$target_abs"
if [[ "$mode" == "dry-run" ]]; then
  printf 'action=none\nconfirmation_required=--apply --confirm-development-reset\n'
  exit 0
fi
require_offline_database
[[ "$(database_identity)" == "$original_identity" ]] || fail "database changed while its copy was being validated"
backup_path="$(mktemp -d "${target_abs}.reset-backup-$(date -u +%Y%m%dT%H%M%SZ).XXXXXX")"
mv "$target_abs" "$backup_path/"
printf 'backup_path=%s\nafter_entries=0\n' "$backup_path"
