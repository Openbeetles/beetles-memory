#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

source "$ROOT/scripts/lib_contract_checks.sh"

budget_file="fixtures/platform/dependency-budgets.json"

if [[ ! -f "$budget_file" ]]; then
  echo "missing dependency budget fixture: $budget_file" >&2
  exit 1
fi

if ! command -v node >/dev/null 2>&1; then
  echo "check_platform_dependency_budget requires node to parse JSON budget fixtures" >&2
  exit 1
fi

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

budget_rows="$(
  node - "$budget_file" <<'NODE'
const fs = require("fs");
const path = process.argv[2];
const budget = JSON.parse(fs.readFileSync(path, "utf8"));
if (budget.schema !== "beetle-memory.platform.dependency-budget.v1") {
  throw new Error(`unexpected dependency budget schema: ${budget.schema}`);
}
for (const [profile, entry] of Object.entries(budget.profiles)) {
  console.log([
    profile,
    entry.package,
    entry.features.join(","),
    entry.forbidden_tree_needles.join("|"),
    entry.required_tree_needles.join("|"),
    entry.store_backend,
    String(entry.sqlite_allowed),
    String(entry.server_listener_allowed),
  ].join("\t"));
}
NODE
)"

while IFS=$'\t' read -r profile package features forbidden_needles required_needles store_backend sqlite_allowed server_listener_allowed; do
  [[ -n "$profile" ]] || continue

  tree="$(cargo tree --locked -p "$package" --no-default-features --features "$features" -e normal,build)"

  IFS='|' read -r -a forbidden <<< "$forbidden_needles"
  for needle in "${forbidden[@]}"; do
    [[ -n "$needle" ]] || continue
    if grep -q "$needle" <<<"$tree"; then
      echo "$tree" >&2
      fail "$profile dependency tree unexpectedly includes $needle"
    fi
  done

  IFS='|' read -r -a required <<< "$required_needles"
  for needle in "${required[@]}"; do
    [[ -n "$needle" ]] || continue
    if ! grep -q "$needle" <<<"$tree"; then
      echo "$tree" >&2
      fail "$profile dependency tree is missing required dependency $needle"
    fi
  done

  if [[ "$sqlite_allowed" == "false" ]] && grep -q "rusqlite" <<<"$tree"; then
    echo "$tree" >&2
    fail "$profile must not compile rusqlite"
  fi

  if [[ "$store_backend" == "sqlite-store" ]] && ! grep -q "rusqlite" <<<"$tree"; then
    echo "$tree" >&2
    fail "$profile sqlite-store budget must compile rusqlite"
  fi

  if [[ "$server_listener_allowed" == "false" ]] && grep -Eq "tokio|hyper|axum|warp|tungstenite" <<<"$tree"; then
    echo "$tree" >&2
    fail "$profile must not compile server/listener dependencies"
  fi
done <<< "$budget_rows"

adapter_manifests=(
  crates/adapter/Cargo.toml
  crates/entry/Cargo.toml
  crates/cli/Cargo.toml
  crates/http/Cargo.toml
  crates/wss/Cargo.toml
  crates/mcp/Cargo.toml
  crates/a2a/Cargo.toml
  crates/llm-gateway/Cargo.toml
)

for manifest in "${adapter_manifests[@]}"; do
  if contract_manifest_has_core_store_dependency "$manifest"; then
    fail "$manifest must not depend on bm-core or bm-store directly"
  fi
done

protocol_manifests=(
  crates/http/Cargo.toml
  crates/wss/Cargo.toml
  crates/mcp/Cargo.toml
  crates/a2a/Cargo.toml
)

for manifest in "${protocol_manifests[@]}"; do
  if contract_manifest_has_protocol_listener_dependency "$manifest"; then
    fail "$manifest must not introduce real server/listener dependencies in the contract layer"
  fi
done

shell_rows="$(
  node - "$budget_file" <<'NODE'
const fs = require("fs");
const path = process.argv[2];
const budget = JSON.parse(fs.readFileSync(path, "utf8"));
if (!budget.delivery_shells || Object.keys(budget.delivery_shells).length === 0) {
  throw new Error("dependency budget fixture is missing delivery_shells entries");
}
for (const [label, entry] of Object.entries(budget.delivery_shells)) {
  console.log([
    label,
    entry.package,
    entry.features.length > 0 ? entry.features.join(",") : "-",
    entry.forbidden_tree_needles.join("|"),
    entry.required_tree_needles.join("|"),
  ].join("\t"));
}
NODE
)"

while IFS=$'\t' read -r label package features forbidden_needles required_needles; do
  [[ -n "$label" ]] || continue

  if [[ "$features" != "-" ]]; then
    shell_tree="$(cargo tree --locked -p "$package" --no-default-features --features "$features" -e normal,build)"
  else
    shell_tree="$(cargo tree --locked -p "$package" --no-default-features -e normal,build)"
  fi

  IFS='|' read -r -a forbidden <<< "$forbidden_needles"
  for needle in "${forbidden[@]}"; do
    [[ -n "$needle" ]] || continue
    if grep -q "$needle" <<<"$shell_tree"; then
      echo "$shell_tree" >&2
      fail "$label dependency tree unexpectedly includes $needle"
    fi
  done

  IFS='|' read -r -a required <<< "$required_needles"
  for needle in "${required[@]}"; do
    [[ -n "$needle" ]] || continue
    if ! grep -q "$needle" <<<"$shell_tree"; then
      echo "$shell_tree" >&2
      fail "$label dependency tree is missing required dependency $needle"
    fi
  done
done <<< "$shell_rows"

bash "$ROOT/scripts/check_llm_gateway_profile_budget.sh"

echo "OK: platform dependency budget checks passed"
