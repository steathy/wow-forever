#!/bin/bash
# Shared helpers for the test scripts. Source it; it never exits by itself except in finish.
TESTS_FAILED=0
pass() { printf 'ok   %s\n' "$1"; }
fail() { printf 'FAIL %s\n' "$1"; TESTS_FAILED=$((TESTS_FAILED + 1)); }
# assert_eq <name> <expected> <actual>
assert_eq() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1: expected [$2], got [$3]"; fi; }
# assert_ok <name> <command...>: the command exits 0
assert_ok() { local name=$1; shift; if "$@" >/dev/null 2>&1; then pass "$name"; else fail "$name (exit $?)"; fi; }
# assert_fails <name> <command...>: the command exits non-zero
assert_fails() { local name=$1; shift; if "$@" >/dev/null 2>&1; then fail "$name (exit 0)"; else pass "$name"; fi; }
# assert_exit <name> <code> <command...>: the command exits with exactly <code>
assert_exit() { local name=$1 want=$2 got; shift 2; "$@" >/dev/null 2>&1; got=$?; assert_eq "$name" "$want" "$got"; }
finish() {
  if [ "$TESTS_FAILED" -eq 0 ]; then echo "all passed"; exit 0; fi
  echo "$TESTS_FAILED failed"; exit 1
}
# conf_effective <main.conf> <conf.d> <key>: the value a TrinityCore server ends up with: the main file first, then
# every *.conf below conf.d in path order, the last assignment winning (ConfigMgr::LoadAdditionalDir).
conf_effective() {
  local main=$1 dir=$2 key=$3
  {
    cat "$main"
    find "$dir" -type f -name '*.conf' 2>/dev/null | LC_ALL=C sort | while IFS= read -r f; do cat "$f"; done
  } | sed -e 's/\r$//' | awk -v k="$key" '
      { line = $0; sub(/^[ \t]+/, "", line) }
      line ~ /^#/ || line !~ /=/ { next }
      { name = line; sub(/[ \t]*=.*/, "", name)
        if (name == k) { v = line; sub(/^[^=]*=[ \t]*/, "", v); sub(/[ \t]+$/, "", v); last = v } }
      END { print last }'
}
