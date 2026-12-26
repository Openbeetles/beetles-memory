#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"

cargo() {
  command cargo --locked "$@"
}
export -f cargo

release_surface_work_root="${BM_RELEASE_SURFACE_WORK_ROOT:-${TMPDIR:-/tmp}}"
if [[ "$release_surface_work_root" != /* || ! -d "$release_surface_work_root" ]]; then
  echo "release surface work root must be an existing absolute directory" >&2
  exit 1
fi
gate_tmp="$(mktemp -d "$release_surface_work_root/bm-release-surface.XXXXXX")"
cleanup() {
  rm -rf "$gate_tmp"
}
trap cleanup EXIT

readonly RELEASE_SURFACE_MIN_AVAILABLE_KIB=$((32 * 1024 * 1024))
release_surface_available_kib="$(df -Pk "$gate_tmp" | awk 'END { print $4 }')"
if [[ ! "$release_surface_available_kib" =~ ^[0-9]+$ ]]; then
  echo "release surface storage probe did not return canonical available KiB" >&2
  exit 1
fi
if ((release_surface_available_kib < RELEASE_SURFACE_MIN_AVAILABLE_KIB)); then
  printf 'release surface requires at least 32 GiB free on the temporary target filesystem; available=%s KiB path=%s\n' \
    "$release_surface_available_kib" "$gate_tmp" >&2
  exit 1
fi

export CARGO_TARGET_DIR="$gate_tmp/cargo-target"
export CARGO_INCREMENTAL=0

ignored_before="$gate_tmp/ignored-before.txt"
ignored_after="$gate_tmp/ignored-after.txt"
git ls-files --others --ignored --exclude-standard | sort > "$ignored_before"

required_docs=(
  "docs/README.md"
  "docs/en/api.md"
  "docs/en/cli-usage.md"
  "docs/en/deployment.md"
  "docs/en/getting-started.md"
  "docs/en/integration.md"
  "docs/en/llm-gateway-integrations.md"
  "docs/en/profiles.md"
  "docs/en/store-backends.md"
  "docs/en/replay-and-archive.md"
  "docs/en/adapters.md"
  "docs/en/operator-guide.md"
  "docs/en/release-checklist.md"
  "docs/en/release-notes-0.16.0.md"
  "docs/en/release-notes-0.15.2.md"
  "docs/en/release-notes-0.15.1.md"
  "docs/en/release-notes-0.15.0.md"
  "docs/en/release-notes-0.14.0.md"
  "docs/en/release-notes-0.13.0.md"
  "docs/en/release-notes-0.12.0.md"
  "docs/en/release-notes-0.11.2.md"
  "docs/en/release-notes-0.11.1.md"
  "docs/en/release-notes-0.11.0.md"
  "docs/en/release-notes-0.10.0.md"
  "docs/en/release-notes-0.9.0.md"
  "docs/en/release-notes-0.8.0.md"
  "docs/en/release-notes-0.7.0.md"
  "docs/en/release-notes-0.6.0.md"
  "docs/en/release-notes-0.5.0.md"
  "docs/en/release-notes-0.4.0.md"
  "docs/zh-CN/api.md"
  "docs/zh-CN/cli-usage.md"
  "docs/zh-CN/deployment.md"
  "docs/zh-CN/getting-started.md"
  "docs/zh-CN/integration.md"
  "docs/zh-CN/llm-gateway-integrations.md"
  "docs/zh-CN/profiles.md"
  "docs/zh-CN/store-backends.md"
  "docs/zh-CN/replay-and-archive.md"
  "docs/zh-CN/adapters.md"
  "docs/zh-CN/operator-guide.md"
  "docs/zh-CN/release-checklist.md"
  "docs/zh-CN/release-notes-0.16.0.md"
  "docs/zh-CN/release-notes-0.15.2.md"
  "docs/zh-CN/release-notes-0.15.1.md"
  "docs/zh-CN/release-notes-0.15.0.md"
  "docs/zh-CN/release-notes-0.14.0.md"
  "docs/zh-CN/release-notes-0.13.0.md"
  "docs/zh-CN/release-notes-0.12.0.md"
  "docs/zh-CN/release-notes-0.11.2.md"
  "docs/zh-CN/release-notes-0.11.1.md"
  "docs/zh-CN/release-notes-0.11.0.md"
  "docs/zh-CN/release-notes-0.10.0.md"
  "docs/zh-CN/release-notes-0.9.0.md"
  "docs/zh-CN/release-notes-0.8.0.md"
  "docs/zh-CN/release-notes-0.7.0.md"
  "docs/zh-CN/release-notes-0.6.0.md"
  "docs/zh-CN/release-notes-0.5.0.md"
  "docs/zh-CN/release-notes-0.4.0.md"
  "dev-docs/archive/completed-plans/deployment-runtime-plan.md"
  "dev-docs/archive/completed-plans/entry-runtime-plan.md"
  "dev-docs/archive/audits/production-hardening-audit-plan.md"
  "dev-docs/gates/release-surface-plan.md"
  "dev-docs/specs/memory/agent-tool-experience-registry-plan.md"
  "dev-docs/specs/memory/long-term-memory-control-surface-plan.md"
  "dev-docs/archive/completed-plans/mutation-operation-receipt-plan.md"
  "dev-docs/soul-and-subject-memory-boundary.md"
)

for doc in "${required_docs[@]}"; do
  if [[ ! -s "$doc" ]]; then
    echo "missing release surface document: $doc" >&2
    exit 1
  fi
done

release_version="0.16.0"
version_manifests=(
  "crates/core/Cargo.toml"
  "crates/store-contract-tests/Cargo.toml"
  "crates/sdk/Cargo.toml"
  "crates/replay/Cargo.toml"
  "crates/eval-certification/Cargo.toml"
  "crates/evolve/Cargo.toml"
  "crates/adapter/Cargo.toml"
  "crates/entry/Cargo.toml"
  "crates/cli/Cargo.toml"
  "crates/http/Cargo.toml"
  "crates/wss/Cargo.toml"
  "crates/mcp/Cargo.toml"
  "crates/a2a/Cargo.toml"
  "crates/llm-gateway/Cargo.toml"
  "crates/ollama-transparent/Cargo.toml"
  "apps/desktop/src-tauri/Cargo.toml"
)

rg -F -q "version = \"$release_version\"" Cargo.toml || {
  echo "workspace package is not on the release version: Cargo.toml" >&2
  exit 1
}

for manifest in "${version_manifests[@]}"; do
  rg -F -q 'version.workspace = true' "$manifest" || {
    echo "workspace package does not inherit workspace version: $manifest" >&2
    exit 1
  }
done

for crate in bm-core bm-sdk bm-replay bm-adapter bm-entry bm-http bm-ollama-transparent; do
  rg -F -q "$crate = { version = \"$release_version\"" Cargo.toml || {
    echo "workspace dependency is not on the release version: $crate" >&2
    exit 1
  }
done

rg -F -q 'repository = "https://github.com/Openbeetles/beetles-memory"' Cargo.toml || {
  echo "workspace package repository metadata is missing or incorrect" >&2
  exit 1
}
rg -F -q 'readme = "README.md"' Cargo.toml || {
  echo "workspace package readme metadata is missing or incorrect" >&2
  exit 1
}

publishable_manifests=(
  "crates/core/Cargo.toml"
  "crates/sdk/Cargo.toml"
  "crates/replay/Cargo.toml"
  "crates/evolve/Cargo.toml"
  "crates/adapter/Cargo.toml"
  "crates/entry/Cargo.toml"
  "crates/ollama-transparent/Cargo.toml"
  "crates/cli/Cargo.toml"
  "crates/llm-gateway/Cargo.toml"
  "crates/http/Cargo.toml"
  "crates/wss/Cargo.toml"
  "crates/mcp/Cargo.toml"
  "crates/a2a/Cargo.toml"
)
for manifest in "${publishable_manifests[@]}"; do
  rg -F -q 'repository.workspace = true' "$manifest" || {
    echo "publishable crate does not inherit repository metadata: $manifest" >&2
    exit 1
  }
  rg -F -q 'readme.workspace = true' "$manifest" || {
    echo "publishable crate does not inherit readme metadata: $manifest" >&2
    exit 1
  }
done

for manifest in crates/a2a/Cargo.toml crates/cli/Cargo.toml crates/http/Cargo.toml crates/mcp/Cargo.toml crates/wss/Cargo.toml; do
  rg -q '^bm-entry(\.workspace = true| = \{ workspace = true)' "$manifest" || {
    echo "bm-entry dependency does not inherit workspace version: $manifest" >&2
    exit 1
  }
done

rg -F -q 'publish = false' apps/desktop/src-tauri/Cargo.toml || {
  echo "bm-desktop must remain outside the crates.io publish set" >&2
  exit 1
}

rg -F -q 'publish = false' crates/eval-certification/Cargo.toml || {
  echo "bm-eval-certification must remain outside the crates.io publish set" >&2
  exit 1
}

for desktop_identity in apps/desktop/package.json apps/desktop/package-lock.json apps/desktop/src-tauri/tauri.conf.json apps/console/package.json; do
  rg -F -q "\"version\": \"$release_version\"" "$desktop_identity" || {
    echo "desktop identity is not on the release version: $desktop_identity" >&2
    exit 1
  }
done

for doc in docs/en/release-notes-0.15.0.md docs/zh-CN/release-notes-0.15.0.md; do
  for marker in 'PostTurnGovernanceJob' 'PostTurnGovernanceFailureStage' 'PostTurnGovernanceFailureCode' 'macOS SDK'; do
    rg -F -qi "$marker" "$doc" || {
      echo "0.15.0 source notes omit required governance SDK marker: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
done

for doc in docs/en/release-notes-0.14.0.md docs/zh-CN/release-notes-0.14.0.md; do
  for marker in 'Store v18' 'macOS SDK' 'VisualInput'; do
    rg -F -qi "$marker" "$doc" || {
      echo "0.14.0 source notes omit required visual SDK marker: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
done

for doc in docs/en/release-notes-0.13.0.md docs/zh-CN/release-notes-0.13.0.md; do
  for marker in 'Store v17' 'macOS SDK' 'system_memory_block'; do
    rg -F -qi "$marker" "$doc" || {
      echo "0.13.0 source notes omit required projection marker: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
done

for doc in docs/en/release-notes-0.12.0.md docs/zh-CN/release-notes-0.12.0.md; do
  for marker in 'Store v17' 'Store v16' 'assistant_messages' 'InterruptedDeliveredPrefix' 'DeleteRaw'; do
    rg -F -q "$marker" "$doc" || {
      echo "0.12.0 source notes omit required breaking-change marker: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
done

for doc in docs/en/release-notes-0.11.2.md docs/zh-CN/release-notes-0.11.2.md; do
  for marker in 'Store v16' 'material v6' 'control revision v4' 'Adapter V2' 'automatic migration'; do
    rg -F -q "$marker" "$doc" || {
      echo "0.11.2 source notes omit required compatibility marker: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
done

for doc in docs/en/release-notes-0.11.0.md docs/zh-CN/release-notes-0.11.0.md; do
  for marker in 'Store v16' 'material v6' 'control revision v4' 'Adapter V2' 'automatic migration' 'MemoryGovernancePolicyRef' 'factual_admission_revision' 'LongTermTransitionBasis'; do
    rg -F -q "$marker" "$doc" || {
      echo "0.11.0 source notes omit required compatibility marker: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
done

for doc in docs/en/release-notes-0.10.0.md docs/zh-CN/release-notes-0.10.0.md; do
  for marker in 'Store v15' 'material v5' 'Adapter V2' 'automatic migration' 'PostTurnLearningInputV3' 'Job V4' 'MemoryLearningService' 'MemoryProceduralSubmissionCapability' 'procedural_reconciliation_status' 'MethodContentRefV1' 'UserLocalTimeProvider' 'governance-model-client-std'; do
    rg -F -q "$marker" "$doc" || {
      echo "0.10.0 source notes omit required compatibility marker: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
done

current_version_docs=(
  "docs/en/getting-started.md"
  "docs/en/integration.md"
  "docs/zh-CN/getting-started.md"
  "docs/zh-CN/integration.md"
)
for doc in "${current_version_docs[@]}"; do
  rg -F -q "bm-sdk = { version = \"$release_version\"" "$doc" || {
    echo "current integration document is not on the release version: $doc" >&2
    exit 1
  }
  rg -F -q "tag = \"v$release_version\"" "$doc" || {
    echo "current integration document omits the source tag: $doc" >&2
    exit 1
  }
done

for doc in docs/en/api.md docs/zh-CN/api.md; do
  rg -F -q "\`bm-sdk\` $release_version" "$doc" || {
    echo "current API document is not on the release version: $doc" >&2
    exit 1
  }
done

for doc in docs/en/integration.md docs/zh-CN/integration.md; do
  for marker in 'PostTurnGovernanceJob' 'MemoryLearningService' 'MemoryLearningEngine' 'typed inspection authority'; do
    rg -F -q "$marker" "$doc" || {
      echo "current integration document omits the production learning owner: doc=$doc marker=$marker" >&2
      exit 1
    }
  done
  if rg -n 'V2 intent|claim_governance_job|run_claimed_governance|legacy_governance_queue_reset_required|reconcile_governance_intents' "$doc"; then
    echo "current integration document exposes a removed or internal learning-worker path: $doc" >&2
    exit 1
  fi
done

current_persistence_truth_docs=(
  "dev-docs/code-quality-governance.md"
  "dev-docs/specs/integration/config-console-plan.md"
  "dev-docs/archive/completed-plans/entry-runtime-plan.md"
  "dev-docs/gates/release-surface-plan.md"
  "dev-docs/archive/completed-plans/runtime-lifecycle-plan.md"
  "dev-docs/specs/memory/inhabited-subject-projection-refactor-plan.md"
  "dev-docs/specs/transcript/conversation-transcript-attribute-plane-plan.md"
  "dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md"
  "dev-docs/specs/transcript/conversation-transcript-substrate-plan.md"
  "dev-docs/archive/completed-plans/deployment-runtime-plan.md"
  "dev-docs/specs/integration/llm-gateway-production-implementation-plan.md"
  "dev-docs/archive/completed-plans/adapter-communication-plan.md"
  "dev-docs/archive/completed-plans/sdk-profile-contract-plan.md"
  "dev-docs/specs/memory/post-turn-memory-governance-plan.md"
  "dev-docs/specs/storage/memory-write-transaction-plan.md"
  "dev-docs/specs/memory/temporal-memory-graph-plan.md"
)

if rg -n -P 'crates/store/(?:src|tests)|cargo (?:test|clippy|tree|doc)[^\n]*-p bm-store(?!-contract-tests)|bm_store::StorePlatform|bm-store::StorePlatform|-> bm-store(?!-contract-tests)' \
  "${current_persistence_truth_docs[@]}"; then
  echo "current persistence truth docs retain the deleted public store owner" >&2
  exit 1
fi

if rg -n 'EntryStoreConfig|StoreBackendKind|\.profile\(' \
  README.md README.zh-CN.md docs/en docs/zh-CN; then
  echo "release surface contains removed store/profile API" >&2
  exit 1
fi

for doc in README.md README.zh-CN.md docs/en/api.md docs/zh-CN/api.md; do
  rg -F -q 'structured_query_facets' "$doc" || {
    echo "release surface omits required structured query facets: $doc" >&2
    exit 1
  }
done

for doc in docs/en/api.md docs/zh-CN/api.md; do
  rg -F -q 'MemoryWriteRequest::GovernedEvidenceDocuments' "$doc" || {
    echo "release surface omits governed evidence document writes: $doc" >&2
    exit 1
  }
  rg -F -q 'MemoryEvidenceDocumentReadRequest' "$doc" || {
    echo "release surface omits governed evidence document reads: $doc" >&2
    exit 1
  }
  rg -F -q 'MemoryRuntime::read_governed_evidence_documents(request)' "$doc" || {
    echo "release surface uses a stale governed evidence read method: $doc" >&2
    exit 1
  }
  rg -F -q '`memory_space_id`, `document_ids`' "$doc" || {
    echo "release surface uses stale governed evidence read fields: $doc" >&2
    exit 1
  }
done

if rg -n 'read_evidence_documents|`owner_refs`, `view`' docs/en/api.md docs/zh-CN/api.md; then
  echo "release surface retains the removed governed evidence read contract" >&2
  exit 1
fi

for doc in docs/en/cli-usage.md docs/zh-CN/cli-usage.md; do
  rg -F -q 'BM_HOST_PROFILE' "$doc" || {
    echo "CLI usage omits the host-native profile selection contract: $doc" >&2
    exit 1
  }
  if rg -n -- '--profile profile-server-linux-dev-full' "$doc"; then
    echo "CLI usage treats Linux dev-full as the generic local profile: $doc" >&2
    exit 1
  fi
done

for doc in docs/en/deployment.md docs/zh-CN/deployment.md; do
  if rg -n 'Local CLI/operator process.*profile-server-linux-dev-full|本地 CLI/operator 进程.*profile-server-linux-dev-full' "$doc"; then
    echo "deployment guide treats Linux dev-full as the generic local profile: $doc" >&2
    exit 1
  fi
done

for marker in \
  'typed `(memory_space_id, mounted_subject_id)` projection' \
  '不是 whole-store snapshot 加标签' \
  '当前 dev 不保留旧 evidence/source-claim/family/export schema' \
  'MemoryRuntime::read_governed_evidence_documents(' \
  '所有 Cargo 执行使用 `--locked`'; do
  rg -F -q "$marker" dev-docs/specs/memory/governed-memory-facet-index-plan.md || {
    echo "P7 truth source omits audited release decision: $marker" >&2
    exit 1
  }
done

locked_cargo_gates=(
  scripts/check_release_surface.sh
  scripts/check_cross_target_compile_gates.sh
  scripts/check_memory_write_transaction_contract.sh
  scripts/check_next_gen_memory_plan.sh
  scripts/check_runtime_budget_contracts.sh
  scripts/check_sdk_host_integration_readiness.sh
  scripts/emit_platform_capability_snapshots.sh
)

gate_enforces_locked_cargo() {
  local gate="$1"
  if rg -F -q 'command cargo --locked "$@"' "$gate"; then
    return 0
  fi
  rg -F -q 'local has_locked=0' "$gate" \
    && rg -F -q '[[ "$arg" == "--locked" ]] && has_locked=1' "$gate" \
    && rg -F -q 'command cargo "$subcommand" --locked "$@"' "$gate" \
    && rg -F -q 'command cargo "$subcommand" --locked --no-default-features "$@"' "$gate"
}

for gate in "${locked_cargo_gates[@]}"; do
  gate_enforces_locked_cargo "$gate" || {
    echo "Cargo gate does not enforce Cargo.lock: $gate" >&2
    exit 1
  }
done

for gate in scripts/*.sh; do
  if gate_enforces_locked_cargo "$gate"; then
    continue
  fi
  if rg -n '(^|[[:space:]])cargo (check|test|clippy|build|tree|run|doc|publish)([[:space:]]|$)' "$gate" \
    | rg -v -- '--locked'; then
    echo "Cargo gate contains an unlocked command: $gate" >&2
    exit 1
  fi
done

if rg -n \
  '当前仍是 whole-space snapshot|当前迁移粒度仍是 whole-space snapshot|migration apply 仍需真实 subject key / scope remap|facet_migration_remap_required_fails_closed|memory_space_migration_fails_closed_when_snapshot_contains_facet_index' \
  dev-docs/README.md \
  dev-docs/archive/roadmaps/sdk-host-integration-readiness-plan.md \
  dev-docs/specs/memory/governed-memory-facet-index-plan.md \
  dev-docs/specs/memory/multi-subject-memory-space-plan.md \
  scripts/check_memory_write_transaction_contract.sh; then
  echo "active truth or gate retains the superseded whole-store/remap contract" >&2
  exit 1
fi

rg -F -q 'MEMORY_FACET_SCHEMA_VERSION = 4' \
  dev-docs/specs/memory/governed-memory-facet-index-plan.md
rg -F -q 'source identity claim，schema 直接为 3' \
  dev-docs/specs/memory/governed-memory-facet-index-plan.md

for public_entry_doc in \
  docs/en/deployment.md docs/zh-CN/deployment.md \
  docs/en/adapters.md docs/zh-CN/adapters.md; do
  rg -q 'StoreBackendConfig::' "$public_entry_doc" || {
    echo "entry runtime public example is not bound to StoreBackendConfig: $public_entry_doc" >&2
    exit 1
  }
done

for doc in "${required_docs[@]}"; do
  if [[ "$doc" == dev-docs/* ]]; then
    rg -q "$(basename "$doc")" dev-docs/README.md README.md || {
      echo "release surface dev-doc is not indexed: $doc" >&2
      exit 1
    }
  elif [[ "$doc" == docs/en/* ]]; then
    rg -q "$(basename "$doc")" docs/en/README.md || {
      echo "release surface English doc is not indexed: $doc" >&2
      exit 1
    }
  elif [[ "$doc" == docs/zh-CN/* ]]; then
    rg -q "$(basename "$doc")" docs/zh-CN/README.md || {
      echo "release surface Chinese doc is not indexed: $doc" >&2
      exit 1
    }
  else
    rg -q "$doc" README.md README.zh-CN.md || {
      echo "release surface public doc is not indexed in README: $doc" >&2
      exit 1
    }
  fi
done

examples=(
  "examples/rust-sdk-embedded/Cargo.toml"
  "examples/server-runtime/Cargo.toml"
  "examples/linux-device/Cargo.toml"
  "examples/esp-standalone-memory/Cargo.toml"
  "examples/esp-embedded-sdk/Cargo.toml"
)

example_tmp_root="$gate_tmp/example-repo"
mkdir -p "$example_tmp_root/examples"
awk '
  /^members = \[/ {
    print
    print "    \"examples/rust-sdk-embedded\","
    print "    \"examples/server-runtime\","
    print "    \"examples/linux-device\","
    print "    \"examples/esp-standalone-memory\","
    print "    \"examples/esp-embedded-sdk\","
    next
  }
  { print }
' "$ROOT/Cargo.toml" > "$example_tmp_root/Cargo.toml"
cp "$ROOT/Cargo.lock" "$example_tmp_root/Cargo.lock"
ln -s "$ROOT/crates" "$example_tmp_root/crates"
ln -s "$ROOT/apps" "$example_tmp_root/apps"

prepare_example_manifest() {
  local manifest="$1"
  local example_dir
  local example_name
  local tmp_example

  example_dir="$(dirname "$manifest")"
  example_name="$(basename "$example_dir")"
  tmp_example="$example_tmp_root/examples/$example_name"
  mkdir -p "$tmp_example"
  sed '/^\[workspace\]$/d' "$ROOT/$manifest" > "$tmp_example/Cargo.toml"
  case "$example_name" in
    rust-sdk-embedded)
      example_lock_dependencies=$' "bm-entry",\n "bm-sdk",'
      ;;
    esp-embedded-sdk)
      example_lock_dependencies=' "bm-sdk",'
      ;;
    linux-device)
      example_lock_dependencies=$' "bm-adapter",\n "bm-entry",\n "bm-sdk",'
      ;;
    server-runtime)
      example_lock_dependencies=$' "bm-entry",\n "bm-http",\n "bm-sdk",'
      ;;
    esp-standalone-memory)
      example_lock_dependencies=$' "bm-adapter",\n "bm-entry",\n "bm-sdk",\n "bm-wss",'
      ;;
    *)
      echo "release surface example lock owner is missing: $example_name" >&2
      exit 1
      ;;
  esac
  printf '\n[[package]]\nname = "bm-example-%s"\nversion = "0.1.0"\ndependencies = [\n%s\n]\n' \
    "$example_name" "$example_lock_dependencies" >> "$example_tmp_root/Cargo.lock"
  if [[ -d "$ROOT/$example_dir/src" ]]; then
    cp -R "$ROOT/$example_dir/src" "$tmp_example/src"
  fi
}

for manifest in "${examples[@]}"; do
  prepare_example_manifest "$manifest"
done

for manifest in "${examples[@]}"; do
  example_name="$(basename "$(dirname "$manifest")")"
  CARGO_TARGET_DIR="$gate_tmp/cargo-target" \
    cargo check -q --locked -p "bm-example-$example_name" --manifest-path "$example_tmp_root/Cargo.toml"
done

# The optional binary is not covered by the default example build.
for example_profile in desktop-macos desktop-linux desktop-windows; do
  CARGO_TARGET_DIR="$gate_tmp/cargo-target" \
    cargo clippy -q --locked -p bm-example-rust-sdk-embedded \
    --manifest-path "$example_tmp_root/Cargo.toml" --no-default-features \
    --features "$example_profile,learning-service" --all-targets -- -D warnings
done

case "$(uname -s)" in
  Darwin)
    host_examples=(rust-sdk-embedded)
    learning_service_profile=desktop-macos
    ;;
  Linux)
    host_examples=(server-runtime linux-device)
    learning_service_profile=desktop-linux
    ;;
  *)
    host_examples=()
    learning_service_profile=""
    ;;
esac
for example_name in "${host_examples[@]}"; do
  CARGO_TARGET_DIR="$gate_tmp/cargo-target" \
    cargo run -q --locked -p "bm-example-$example_name" --manifest-path "$example_tmp_root/Cargo.toml"
done
if [[ -n "$learning_service_profile" ]]; then
  CARGO_TARGET_DIR="$gate_tmp/cargo-target" \
    cargo run -q --locked -p bm-example-rust-sdk-embedded \
    --manifest-path "$example_tmp_root/Cargo.toml" --no-default-features \
    --features "$learning_service_profile,learning-service" --bin learning-service
fi

publishable=(
  "bm-core"
  "bm-sdk"
  "bm-replay"
  "bm-evolve"
  "bm-adapter"
  "bm-entry"
  "bm-ollama-transparent"
  "bm-cli"
  "bm-llm-gateway"
  "bm-http"
  "bm-wss"
  "bm-mcp"
  "bm-a2a"
)

cargo doc --locked --no-deps --no-default-features \
  -p bm-core \
  -p bm-sdk \
  -p bm-replay \
  -p bm-evolve \
  -p bm-adapter \
  -p bm-entry \
  -p bm-cli \
  -p bm-llm-gateway \
  -p bm-ollama-transparent \
  -p bm-http \
  -p bm-wss \
  -p bm-mcp \
  -p bm-a2a

cargo test --locked -p bm-core --test subject_soul_provisioning_contract
cargo test --locked -p bm-sdk --test subject_soul_public_contract \
  --no-default-features --features sqlite-store
cargo test --locked -p bm-store-contract-tests --test subject_soul_store_contract \
  --features sqlite-store

# PL3 must also work for real consumers without the replay harness.
cargo test --locked -p bm-sdk --no-default-features --features sqlite-store \
  --test production_learning_contract --test production_persona_learning_contract \
  --test user_local_time_projection_contract
cargo test --locked -p bm-entry --no-default-features \
  --features governance-model-client-std,bm-sdk/sqlite-store \
  --test post_turn_learning_worker_contract --test memory_learning_service_contract

# PL2 is feature-gated and must not disappear behind a default-workspace 0-test result.
cargo test --locked -p bm-core --test post_turn_memory_governance_contract
# PFI2 intake, transaction and reconciliation unit tests need both features.
cargo test --locked -p bm-core --test post_turn_learning_contract \
  --test agent_tool_experience_owner_contract
# Include every SDK integration suite under the same explicit feature boundary,
# including production promotion, public authority, projection and archive tests.
cargo test --locked -p bm-sdk --lib --tests --no-default-features \
  --features nonproduction-replay-harness,sqlite-store
cargo test --locked -p bm-entry --no-default-features \
  --features governance-model-client-std,nonproduction-replay-harness,bm-sdk/sqlite-store
cargo test --locked -p bm-entry --no-default-features \
  --test post_turn_learning_capability_contract
cargo test --locked -p bm-store-contract-tests --no-default-features \
  --features sqlite-store

cargo clippy --locked -p bm-core --all-targets -- -D warnings
cargo clippy --locked -p bm-sdk --all-targets --no-default-features \
  --features nonproduction-replay-harness,sqlite-store -- -D warnings
cargo clippy --locked -p bm-entry --all-targets --no-default-features \
  --features governance-model-client-std,nonproduction-replay-harness,bm-sdk/sqlite-store -- -D warnings

# ISP safe surfaces and actual local HTTP delivery require the official reqwest client.
cargo test --locked -p bm-llm-gateway --no-default-features \
  --features client-reqwest,nonproduction-replay-harness \
  --test openai_chat_contract --test audit_report_contract
cargo clippy --locked -p bm-llm-gateway --all-targets --no-default-features \
  --features client-reqwest,nonproduction-replay-harness -- -D warnings

BM_CAPABILITY_SNAPSHOTS_CHECKED=0 bash scripts/emit_platform_capability_snapshots.sh --check
export BM_CAPABILITY_SNAPSHOTS_CHECKED=1
bash scripts/check_entry_runtime_contract.sh
bash scripts/check_deployment_runtime_contract.sh
bash scripts/check_profile_matrix.sh
export BM_PROFILE_MATRIX_DONE=1
bash scripts/check_next_gen_memory_plan.sh
export BM_MEMORY_BENCHMARK_WALL_DONE=1
bash scripts/check_long_term_memory_control_surface.sh
bash scripts/check_conversation_transcript_substrate.sh
bash scripts/check_conversation_transcript_attr_plane.sh
bash scripts/check_production_hardening_contract.sh

for needle in \
  "Agent Tool Registry" \
  "agent_tool_hints" \
  "no_governed_tool_experience" \
  "host_execution_required" \
  "/agent-tool-registries/{id}"
do
  rg -F -q "$needle" docs/en/api.md docs/zh-CN/api.md dev-docs/specs/memory/agent-tool-experience-registry-plan.md
done

publish_dry_run() {
  local crate="$1"
  local extra=()

  case "$crate" in
    bm-core)
      ;;
    bm-sdk)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      ;;
    bm-replay)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      extra+=(--config 'patch.crates-io.bm-sdk.path="crates/sdk"')
      ;;
    bm-evolve)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      extra+=(--config 'patch.crates-io.bm-sdk.path="crates/sdk"')
      ;;
    bm-adapter)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      extra+=(--config 'patch.crates-io.bm-sdk.path="crates/sdk"')
      ;;
    bm-entry)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      extra+=(--config 'patch.crates-io.bm-sdk.path="crates/sdk"')
      extra+=(--config 'patch.crates-io.bm-replay.path="crates/replay"')
      extra+=(--config 'patch.crates-io.bm-adapter.path="crates/adapter"')
      ;;
    bm-cli|bm-llm-gateway)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      extra+=(--config 'patch.crates-io.bm-sdk.path="crates/sdk"')
      extra+=(--config 'patch.crates-io.bm-replay.path="crates/replay"')
      extra+=(--config 'patch.crates-io.bm-adapter.path="crates/adapter"')
      extra+=(--config 'patch.crates-io.bm-entry.path="crates/entry"')
      ;;
    bm-http)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      extra+=(--config 'patch.crates-io.bm-sdk.path="crates/sdk"')
      extra+=(--config 'patch.crates-io.bm-replay.path="crates/replay"')
      extra+=(--config 'patch.crates-io.bm-adapter.path="crates/adapter"')
      extra+=(--config 'patch.crates-io.bm-entry.path="crates/entry"')
      extra+=(--config 'patch.crates-io.bm-ollama-transparent.path="crates/ollama-transparent"')
      ;;
    bm-wss|bm-mcp|bm-a2a)
      extra+=(--config 'patch.crates-io.bm-core.path="crates/core"')
      extra+=(--config 'patch.crates-io.bm-sdk.path="crates/sdk"')
      extra+=(--config 'patch.crates-io.bm-replay.path="crates/replay"')
      extra+=(--config 'patch.crates-io.bm-adapter.path="crates/adapter"')
      extra+=(--config 'patch.crates-io.bm-entry.path="crates/entry"')
      ;;
    bm-ollama-transparent)
      ;;
    *)
      echo "missing publish dry-run patch mapping: $crate" >&2
      exit 1
      ;;
  esac

  if ((${#extra[@]} == 0)); then
    cargo publish --locked --dry-run --allow-dirty -p "$crate"
  else
    cargo publish --locked --dry-run --allow-dirty -p "$crate" "${extra[@]}"
  fi
}

for crate in "${publishable[@]}"; do
  publish_dry_run "$crate"
done

if rg -n "adapter-beetle|source_kind.*beetle|nested_beetle_error|beetle_host|beetle_adapter|beetle_source|default_host.*beetle" \
  docs examples crates README.md; then
  echo "release surface contains source-project-bound public wording" >&2
  exit 1
fi

if rg -n "workflow runner|skill marketplace|管理控制台|TLS certificate|TLS 证书|TLS termination|TLS 终止" \
  docs examples crates README.md | rg -v "不|不能|不启动|not|Red Lines|Drift"; then
  echo "release surface appears to include out-of-scope runtime surface" >&2
  exit 1
fi

git ls-files --others --ignored --exclude-standard | sort > "$ignored_after"
if ! diff -u "$ignored_before" "$ignored_after"; then
  echo "release surface gate changed ignored repository artifacts" >&2
  exit 1
fi

echo "OK: release surface gate passed"
