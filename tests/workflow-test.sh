#!/bin/bash
# The release workflow's "Already published?" step, run as GitHub runs it (bash -eo pipefail) with a stand-in
# publish.sh: true/false reach the step output; a registry error fails the step and writes no output.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$(dirname "$here")
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
step=$(awk '/^ +id: exists$/ { f = 1 } f && /^ +run: \|$/ { r = 1; next } r && /^ +- / { exit } r { sub(/^ +/, ""); print }' \
  "$repo/.github/workflows/release.yml")
assert_ok "the step is found in release.yml" test -n "$step"
mkdir -p "$work/scripts"
# shellcheck disable=SC2016  # $STUB expands in the stand-in
printf '#!/bin/bash\ncase "$STUB" in true|false) echo "$STUB" ;; garbage) echo maybe ;; *) echo "registry error" >&2; exit 1 ;; esac\n' \
  > "$work/scripts/publish.sh"
chmod +x "$work/scripts/publish.sh"
# run_step <body> <stub answer>: a step body in $work as GitHub runs it; the step output goes to $work/out
# shellcheck disable=SC2317  # called indirectly, through assert_ok and assert_fails
run_step() {
  : > "$work/out"
  (cd "$work" && STUB=$2 GITHUB_OUTPUT="$work/out" IMAGE_REPO=test/repo VERSION=v1.0.0-aaaaaaa \
    bash --noprofile --norc -eo pipefail -c "$1")
}
for answer in true false; do
  assert_ok "the step succeeds when the registry answers $answer" run_step "$step" "$answer"
  assert_eq "the step outputs exists=$answer" "exists=$answer" "$(cat "$work/out")"
done
assert_fails "the step fails on a registry error" run_step "$step" error
assert_eq "no output after a registry error" "" "$(cat "$work/out")"
assert_fails "the step fails on an unexpected answer" run_step "$step" garbage
assert_eq "no output after an unexpected answer" "" "$(cat "$work/out")"
# control: this harness sees the bug it guards against (echo "exists=$(...)" passes with an empty value)
# shellcheck disable=SC2016  # expands inside the step
old='echo "exists=$(scripts/publish.sh exists --repo "$IMAGE_REPO" --version "$VERSION")" >> "$GITHUB_OUTPUT"'
assert_ok "control: the old echo form hides a registry error" run_step "$old" error
assert_eq "control: the old echo form outputs an empty value" "exists=" "$(cat "$work/out")"
finish
