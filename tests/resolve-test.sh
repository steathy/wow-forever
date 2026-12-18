#!/bin/bash
# resolve-upstream.sh against two known tags (design §6.2). Needs an authenticated gh.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$(dirname "$here")
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
get() { sed -n "s/^$1=//p" <<<"$2"; }
sha7=$(git -C "$repo" rev-parse --short=7 HEAD)

out=$("$repo/scripts/resolve-upstream.sh" v0.1.43); rc=$?
assert_eq "v0.1.43 resolves" 0 "$rc"
assert_eq "FOREVER_REF" v0.1.43 "$(get FOREVER_REF "$out")"
assert_eq "FOREVER_VERSION" "v0.1.43-$sha7" "$(get FOREVER_VERSION "$out")"
assert_eq "TDB world file" TDB_full_world_forever_2026_10_14.sql "$(get TDB_WORLD_FILE "$out")"
assert_eq "TDB hotfixes file" TDB_full_hotfixes_forever_2026_10_14.sql "$(get TDB_HOTFIXES_FILE "$out")"
assert_eq "TDB URL" https://github.com/Karrz1/ForeverCore/releases/download/forever-tdb-2026-10-14/TDB_full_forever_2026_10_14.7z "$(get TDB_URL "$out")"
assert_eq "TDB digest" 373cdca7963927d4d67933032b4b858a811eae0af960d4de4ff19833a88d4f41 "$(get TDB_SHA256 "$out")"
assert_eq "v0.1.43 lists 19 builds" 19 "$(get CLIENT_BUILDS "$out" | tr ',' '\n' | wc -l)"
assert_eq "v0.1.43 prefers 71427" 71427 "$(get CLIENT_BUILDS "$out" | cut -d, -f1)"
assert_eq "OUR_SHA is the full commit" "$(git -C "$repo" rev-parse HEAD)" "$(get OUR_SHA "$out")"

out=$("$repo/scripts/resolve-upstream.sh" v0.1.42.1); rc=$?
assert_eq "v0.1.42.1 resolves" 0 "$rc"
assert_eq "v0.1.42.1 lists 18 builds" 18 "$(get CLIENT_BUILDS "$out" | tr ',' '\n' | wc -l)"
assert_eq "v0.1.42.1 is not the newest tag" false "$(get IS_NEWEST "$out")"

out=$("$repo/scripts/resolve-upstream.sh"); rc=$?
assert_eq "default resolves" 0 "$rc"
assert_eq "default is the newest tag" true "$(get IS_NEWEST "$out")"

assert_fails "non-release tag is refused" "$repo/scripts/resolve-upstream.sh" forever-tdb-2026-10-14
assert_fails "unknown tag fails" "$repo/scripts/resolve-upstream.sh" v9.9.9
finish
