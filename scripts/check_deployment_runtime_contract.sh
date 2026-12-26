#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

source "$ROOT/scripts/lib_contract_checks.sh"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

hit_file="$(mktemp "${TMPDIR:-/tmp}/bm-deployment-contract-hit.XXXXXX")"
trap 'rm -f "$hit_file"' EXIT

case "$(uname -s)" in
  Darwin) http_console_production_feature="profile-desktop-macos-standalone-memory" ;;
  Linux) http_console_production_feature="profile-server-linux-memory-gateway" ;;
  *) fail "bm-http-console has no production profile for this deployment target" ;;
esac

assert_feature_set_rejected() {
  local package="$1"
  local feature_set="$2"
  local expected="$3"
  local output

  if output="$(cargo check --locked -p "$package" --no-default-features --features "$feature_set" 2>&1)"; then
    echo "FAIL: $package feature set should have been rejected: $feature_set" >&2
    exit 1
  fi

  if ! grep -q "$expected" <<<"$output"; then
    echo "FAIL: $package feature set rejected for unexpected reason: $feature_set" >&2
    echo "$output" >&2
    exit 1
  fi
}

assert_default_feature_set_rejected() {
  local package="$1"
  local feature_set="$2"
  local expected="$3"
  local output

  if output="$(cargo check --locked -p "$package" --features "$feature_set" 2>&1)"; then
    echo "FAIL: $package default + feature set should have been rejected: $feature_set" >&2
    exit 1
  fi

  if ! grep -q "$expected" <<<"$output"; then
    echo "FAIL: $package default + feature set rejected for unexpected reason: $feature_set" >&2
    echo "$output" >&2
    exit 1
  fi
}

cargo test --locked -p bm-http --no-default-features \
  --features "server-std,$http_console_production_feature" \
  --test http_runtime_contract
cargo test --locked -p bm-http --no-default-features \
  --features "server-std,$http_console_production_feature" \
  --test http_backend_contract
cargo test --locked -p bm-http --no-default-features \
  --features "server-std,http-console-bin,$http_console_production_feature" \
  --bin bm-http-console
cargo test --locked -p bm-wss --features server-std --test wss_runtime_contract
cargo test --locked -p bm-wss --features server-std --test wss_backend_contract
cargo test --locked -p bm-mcp --features server-stdio --test mcp_runtime_contract
cargo test --locked -p bm-mcp --features server-stdio --test mcp_stdio_contract
cargo test --locked -p bm-mcp --features server-stdio --bin bm-mcp-server
cargo test --locked -p bm-a2a --features bridge-http --test a2a_runtime_contract
cargo test --locked -p bm-a2a --features bridge-http --test a2a_http_contract

removed_axum_feature="server""-axum"

if contract_rg_match "${removed_axum_feature}" \
  Cargo.toml README.md docs crates examples scripts; then
  fail "deployment runtime surface still contains removed placeholder feature names"
fi

for crate in crates/http crates/wss crates/mcp crates/a2a crates/llm-gateway; do
  if contract_rg_match 'bm_core::|bm_store::|crates/core|crates/store' "$crate/src"; then
    fail "transport backend must not import core/store directly: $crate"
  fi
  if contract_manifest_has_core_store_dependency "$crate/Cargo.toml"; then
    fail "transport backend manifest must not depend on bm-core or bm-store directly: $crate"
  fi
done

if contract_rg_match 'pub fn serve_.*stream_from_peer|pub fn serve_http_stream[<(]|pub fn serve_mcp_streamable_http_stream[<(]|pub fn serve_a2a_http_stream[<(]|pub peer_is_loopback:|pub authenticated: bool' \
  crates/http/src crates/mcp/src crates/wss/src crates/a2a/src crates/entry/src; then
  fail "network adapter exposes caller-forgeable local trust"
fi

if contract_rg_match_multiline 'pub fn [^{;]*(\bTcpStream\b|Read[[:space:]]*\+[[:space:]]*Write|Write[[:space:]]*\+[[:space:]]*Read)' \
  crates/a2a/src; then
  fail "A2A network API must accept EntryAcceptedTcpStream, not bare TCP or Read + Write"
fi

for required in \
  'pub fn serve_http_accepted_stream' \
  'pub fn handle_http_in_process_request' \
  'pub fn serve_mcp_streamable_http_accepted_stream' \
  'pub fn serve_wss_accepted_stream' \
  'pub fn serve_a2a_http_accepted_stream' \
  'pub fn handle_in_process_request' \
  'pub fn handle_mcp_streamable_http_in_process_request'; do
  rg -F -q "$required" crates/http/src crates/mcp/src/lib.rs crates/wss/src/lib.rs crates/a2a/src/lib.rs || {
    fail "explicit transport trust boundary is missing: $required"
  }
done

if contract_rg_match 'A2aBridge[^\n]*EntryAuthDecision|auth: EntryAuthDecision|request_identity_owner: AdapterRequestIdentityOwner' \
  crates/a2a/src; then
  fail "A2A bridge must not cache a network principal across requests"
fi

transport_bin_dirs=()
for dir in crates/http/src/bin crates/mcp/src/bin crates/wss/src/bin crates/a2a/src/bin; do
  if [[ -d "$dir" ]]; then
    transport_bin_dirs+=("$dir")
  fi
done
if [[ "${#transport_bin_dirs[@]}" -eq 0 ]]; then
  fail "no production transport binary directories found"
fi
if contract_rg_match 'EntryTransportConfig::all_enabled\(\)' "${transport_bin_dirs[@]}"; then
  fail "production transport binary must enable only the transport it serves"
fi

rg -F -q 'pub fn accept(listener: &TcpListener)' crates/entry/src/accepted_tcp.rs || {
  fail "accepted TCP authority must be constructed only by listener accept"
}

if contract_rg_match 'adapter-beetle|source_kind.*beetle|beetle_host|beetle_adapter|beetle_source|qq|feishu|wecom|dingtalk' \
  crates/http/src crates/wss/src crates/mcp/src crates/a2a/src \
  crates/http/tests crates/wss/tests crates/mcp/tests crates/a2a/tests; then
  fail "deployment runtime surface must not contain source-project or product-channel identifiers"
fi

tree="$(cargo tree --locked -p bm-entry --no-default-features --features profile-esp-standalone-memory -e normal,build)"
if grep -En 'rusqlite|axum|tokio|hyper|tungstenite' <<<"$tree" >"$hit_file"; then
  echo "FAIL: ESP standalone entry must not pull sqlite or server-heavy network deps" >&2
  cat "$hit_file" >&2
  exit 1
fi

tree="$(cargo tree --locked -p bm-entry --no-default-features --features profile-esp-embedded-sdk -e normal,build)"
if grep -En 'rusqlite|axum|tokio|hyper|tungstenite' <<<"$tree" >"$hit_file"; then
  echo "FAIL: ESP embedded SDK entry must not pull sqlite or server-heavy network deps" >&2
  cat "$hit_file" >&2
  exit 1
fi

tree="$(cargo tree --locked -p bm-http --no-default-features --features profile-esp-standalone-memory -e normal,build)"
if grep -En 'bm-ollama-transparent|rusqlite|axum|tokio|hyper|tungstenite' <<<"$tree" >"$hit_file"; then
  echo "FAIL: ESP standalone HTTP contract must not pull desktop, sqlite, or server-heavy deps" >&2
  cat "$hit_file" >&2
  exit 1
fi

tree="$(cargo tree --locked -p bm-http --no-default-features --features profile-esp-embedded-sdk -e normal,build)"
if grep -En 'bm-ollama-transparent|rusqlite|axum|tokio|hyper|tungstenite' <<<"$tree" >"$hit_file"; then
  echo "FAIL: ESP embedded SDK HTTP contract must not pull desktop, sqlite, or server-heavy deps" >&2
  cat "$hit_file" >&2
  exit 1
fi

assert_feature_set_rejected bm-entry "governance-model-client-reqwest,profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-entry "governance-model-client-reqwest,profile-esp-embedded-sdk" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-entry "governance-model-client-std,profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-entry "tls-ring,profile-esp-standalone-memory" "bm-entry tls-ring and tls-aws-lc are forbidden for ESP profiles"
assert_feature_set_rejected bm-entry "tls-aws-lc,profile-esp-embedded-sdk" "bm-entry tls-ring and tls-aws-lc are forbidden for ESP profiles"
assert_feature_set_rejected bm-cli "governance-model-client-std,profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-cli "governance-model-client-std,profile-esp-embedded-sdk" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_default_feature_set_rejected bm-cli "profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_default_feature_set_rejected bm-cli "profile-esp-embedded-sdk" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"

assert_feature_set_rejected bm-http "server-std,profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-http "server-std,profile-esp-embedded-sdk" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-wss "server-std,profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-wss "server-std,profile-esp-embedded-sdk" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-mcp "server-stdio,profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-mcp "server-stdio,profile-esp-embedded-sdk" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-a2a "bridge-http,profile-esp-standalone-memory" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"
assert_feature_set_rejected bm-a2a "bridge-http,profile-esp-embedded-sdk" "bm-entry governance-model-client-reqwest is forbidden for ESP profiles"

echo "check_deployment_runtime_contract: ok"
