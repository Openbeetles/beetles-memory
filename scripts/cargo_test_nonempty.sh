#!/usr/bin/env bash
# Wrapper around `cargo test --locked` that fails when a filtered test run executes 0 tests
# (handles ANSI color codes, positional + `--` filters, value-taking flags, `--exact`,
# duplicate `--locked` deduplication, and multi-filter partial zero-match protection).
set -euo pipefail

TMP_DIR="${TMPDIR:-/tmp}"
TMP_OUT="$(mktemp "${TMP_DIR%/}/cargo-test-nonempty.XXXXXX")"
trap 'rm -f "$TMP_OUT"' EXIT

PASS_ARGS=()
FILTERS=()
SEEN_DD=0
EXACT=0
SKIP_NEXT=0

for arg in "$@"; do
  if [ "$SKIP_NEXT" -eq 1 ]; then
    PASS_ARGS+=("$arg")
    SKIP_NEXT=0
    continue
  fi

  if [ "$SEEN_DD" -eq 0 ]; then
    if [ "$arg" = "--locked" ]; then
      continue
    fi
    PASS_ARGS+=("$arg")
    case "$arg" in
      --)
        SEEN_DD=1
        ;;
      -p|--package|--exclude|--bin|--example|--test|--bench|--features|--target|--target-dir|-m|--manifest-path|--profile|-j|--jobs|--color|--message-format|-F|-Z|--config)
        SKIP_NEXT=1
        ;;
      -*)
        ;;
      *)
        FILTERS+=("$arg")
        ;;
    esac
  else
    PASS_ARGS+=("$arg")
    case "$arg" in
      --exact)
        EXACT=1
        ;;
      --test-threads|--skip|--format|--color|--logfile|--shuffle-seed|-Z)
        SKIP_NEXT=1
        ;;
      -*)
        ;;
      *)
        FILTERS+=("$arg")
        ;;
    esac
  fi
done

set +e
cargo test --locked ${PASS_ARGS[@]+"${PASS_ARGS[@]}"} 2>&1 | tee "$TMP_OUT"
STATUS=${PIPESTATUS[0]}
set -e

if [ "$STATUS" -ne 0 ]; then
  exit "$STATUS"
fi

STRIPPED="$(sed -E $'s/\x1B\\[[0-9;]*[A-Za-z]//g' "$TMP_OUT")"

PASSED="$(printf '%s\n' "$STRIPPED" | awk '
  /^test result: ok\./ {
    for (i = 1; i <= NF; i++) {
      if ($i == "passed;" && i > 1) {
        sum += $(i - 1) + 0
      }
    }
  }
  END { print sum + 0 }
')"

if [ "$PASSED" -le 0 ]; then
  echo "[cargo-test-nonempty] FAIL: matched 0 passed tests (args: $*)" >&2
  exit 1
fi

if [ "${#FILTERS[@]}" -gt 0 ]; then
  for flt in "${FILTERS[@]}"; do
    if ! printf '%s\n' "$STRIPPED" | awk -v f="$flt" -v exact="$EXACT" '
      /^test / && /\.\.\. ok( <|$)/ {
        name = $0
        sub(/^test[[:space:]]+/, "", name)
        sub(/[[:space:]]+\.\.\. ok( <.*)?$/, "", name)
        sub(/[[:space:]]+-[[:space:]]+(should panic|compile fail|compile)$/, "", name)
        if (exact == 1 ? (name == f) : (index(name, f) > 0)) {
          found = 1
          exit 0
        }
      }
      END { exit (found ? 0 : 1) }
    '; then
      echo "[cargo-test-nonempty] FAIL: filter '$flt' matched 0 passed tests (args: $*)" >&2
      exit 1
    fi
  done
fi
