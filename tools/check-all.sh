#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Usage: tools/check-all.sh [--quick|--static|--selftest]
#
# Every check of this repository, one PASS or FAIL line each; exit 1 when any
# fails. --quick is the full run (the workspace is small), --static leaves out
# what compiles, --selftest proves that each check can fail.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 1

failed=0

check() { # <name> <command...>
  local name="$1" out
  shift
  if out="$("$@" 2>&1)"; then
    echo "PASS $name"
  else
    echo "FAIL $name"
    printf '%s\n' "$out" | tail -n 40
    failed=1
  fi
}

# The library is general: it names none of the programs that use it.
sources() {
  local rc=0
  grep -rnE 'FocusForge|focusforge_capture' crates/*/src || rc=$?
  [ "$rc" -eq 1 ]
}

selftest() {
  local root="$PWD"
  # Global: the EXIT trap runs after this function's locals are gone.
  tmp="$(mktemp -d)" || return 1
  trap 'rm -rf "$tmp"' EXIT
  export CARGO_TARGET_DIR="$tmp/target"

  expect() { # <check that must fail, or none> <command that breaks the copy>
    local want="$1" break="$2" out rc=0
    rm -rf "$tmp/copy"
    mkdir "$tmp/copy"
    (cd "$root" && git ls-files -co --exclude-standard -z | tar --null -cf - -T -) |
      tar -xf - -C "$tmp/copy"
    (cd "$tmp/copy" && eval "$break")
    out="$("$tmp/copy/tools/check-all.sh" 2>&1)" || rc=$?
    if [ "$want" = none ] && [ "$rc" -eq 0 ]; then
      echo "PASS selftest: an unbroken copy"
    elif [ "$want" != none ] && [ "$rc" -ne 0 ] && grep -qx "FAIL $want" <<<"$out"; then
      echo "PASS selftest: $want can fail"
    else
      echo "FAIL selftest: $want (exit $rc)"
      printf '%s\n' "$out" | tail -n 40
      failed=1
    fi
  }

  local lib=crates/focusrailphantom/src/lib.rs
  expect none true
  expect fmt "printf 'pub fn  unformatted( ) {}\n' >>$lib"
  expect clippy "printf '\n/// Lint.\npub fn lint(v: &Vec<u8>) -> usize {\n    v.len()\n}\n' >>$lib"
  expect tests "printf '\n#[test]\nfn broken() {\n    panic!();\n}\n' >>$lib"
  expect licences "sed -i.bak 's/^license = .*/license = \"AGPL-3.0-only\"/' Cargo.toml && rm Cargo.toml.bak"
  expect sources "printf '// FocusForge\n' >>$lib"
}

case "${1:-}" in
  --selftest)
    selftest
    ;;
  --static)
    check fmt cargo fmt --all --check
    check licences cargo deny check licenses
    check sources sources
    ;;
  --quick | "")
    check fmt cargo fmt --all --check
    check clippy cargo clippy --workspace --all-targets -- -D warnings
    check tests cargo test --workspace --no-fail-fast
    check licences cargo deny check licenses
    check sources sources
    ;;
  *)
    echo "usage: tools/check-all.sh [--quick|--static|--selftest]" >&2
    exit 2
    ;;
esac
exit "$failed"
