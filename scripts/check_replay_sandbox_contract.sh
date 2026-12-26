#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

assert_tree_excludes() {
  local package="$1"
  local feature_set="$2"
  local needle="$3"
  local tree
  if [[ -n "$feature_set" ]]; then
    tree="$(cargo tree --locked -e normal,build -p "$package" --no-default-features --features "$feature_set")"
  else
    tree="$(cargo tree --locked -e normal,build -p "$package" --no-default-features)"
  fi
  if grep -q "$needle" <<<"$tree"; then
    echo "$package feature set unexpectedly includes $needle: ${feature_set:-<none>}" >&2
    exit 1
  fi
}

assert_tree_includes() {
  local package="$1"
  local feature_set="$2"
  local needle="$3"
  local tree
  if [[ -n "$feature_set" ]]; then
    tree="$(cargo tree --locked -e normal,build -p "$package" --no-default-features --features "$feature_set")"
  else
    tree="$(cargo tree --locked -e normal,build -p "$package" --no-default-features)"
  fi
  if ! grep -q "$needle" <<<"$tree"; then
    echo "$package feature set should include $needle: ${feature_set:-<none>}" >&2
    exit 1
  fi
}

cargo fmt --all -- --check
bash scripts/check_profile_matrix.sh

cargo test --locked -p bm-core --test dependency_feature_contract --no-default-features --features profile-server-linux-dev-full,nonproduction-replay-harness
cargo test --locked -p bm-sdk --no-default-features --features nonproduction-replay-harness --test capability_catalog

cargo test --locked -p bm-replay --all-features
cargo test --locked -p bm-evolve --all-features

assert_tree_excludes bm-replay "" "rusqlite"
assert_tree_includes bm-replay "sqlite-store" "rusqlite"
assert_tree_excludes bm-replay "" "bm-eval-certification"
assert_tree_excludes bm-replay "sqlite-store" "bm-eval-certification"
assert_tree_excludes bm-replay "" "windows-sys"

test ! -e crates/replay/build.rs
test ! -e crates/replay/build_support.rs
test ! -d crates/replay/src/bin
test ! -d crates/replay/fixtures
if rg -q '^(libc|windows-sys|sha2)\b|\[build-dependencies\]' crates/replay/Cargo.toml; then
  echo "bm-replay manifest unexpectedly contains heavy certification dependencies" >&2
  exit 1
fi
